//! video-mesh-gui : interface graphique (même style que remesh).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // pas de console sous Windows

mod theme;
mod viewer;

use eframe::egui::{self, Color32, RichText};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;
use theme::*;
use videomesh::ingest::{self, Kind};
use videomesh::ply::{self, TexturedMesh};
use videomesh::{Event, Format, Gpu, Matcher, Options, Quality, STEPS};
use viewer::{Image, Viewer};

fn main() -> eframe::Result {
    let start: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
    // Anticrénelage (MSAA) si possible ; certaines cartes ne le proposent pas : on relance sans.
    let first = run(4, start.clone());
    if first.is_err() { run(0, start) } else { first }
}

fn run(multisampling: u16, start: Vec<PathBuf>) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("video-mesh : photos et vidéos vers mesh 3D")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([800.0, 500.0])
            .with_drag_and_drop(true),
        depth_buffer: 24,
        multisampling,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "video-mesh",
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            let mut app = App::new(cc.egui_ctx.clone());
            app.add_inputs(start);
            Ok(Box::new(app))
        }),
    )
}

enum Msg {
    Step(usize),
    Progress(f32),
    Log(String),
    Done(videomesh::Outcome),
    Preview(TexturedMesh, Vec<Arc<Image>>),
    Error(String),
}

struct ResultInfo {
    mesh: PathBuf,
    images: usize,
    registered: Option<usize>,
    seconds: f64,
    vertices: usize,
    triangles: usize,
}

struct App {
    ctx: egui::Context,
    inputs: Vec<PathBuf>,
    output: Option<PathBuf>,
    output_chosen: bool,
    opts: Options,
    fps_auto: bool,
    fps: f64,
    missing: Vec<String>,
    viewer: Viewer,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    cancel: Arc<AtomicBool>,
    busy: Option<Instant>,
    step: Option<usize>,
    progress: f32,
    log: Vec<String>,
    show_log: bool,
    status: (String, Color32),
    result: Option<ResultInfo>,
    auto_screenshot: Option<(PathBuf, u32)>,
}

impl App {
    fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = channel();
        let opts = Options { keep_work: true, ..Options::default() };
        let mut app = App {
            ctx,
            inputs: Vec::new(),
            output: None,
            output_chosen: false,
            opts,
            fps_auto: true,
            fps: 2.0,
            missing: Vec::new(),
            viewer: Viewer::default(),
            tx,
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
            busy: None,
            step: None,
            progress: 0.0,
            log: Vec::new(),
            show_log: false,
            status: ("Ajoute des photos ou des vidéos (ou glisse-les dans la fenêtre).".into(), TEXT_WEAK),
            result: None,
            auto_screenshot: std::env::var_os("VIDEOMESH_GUI_SCREENSHOT").map(|p| (PathBuf::from(p), 0)),
        };
        app.check_tools();
        if let Some(p) = std::env::var_os("VIDEOMESH_GUI_PREVIEW") {
            app.load_preview(PathBuf::from(p), None);
        }
        app
    }

    fn check_tools(&mut self) {
        self.missing = self.opts.tools.missing(true);
    }

    fn add_inputs(&mut self, paths: Vec<PathBuf>) {
        if self.busy.is_some() {
            return;
        }
        let before = self.inputs.len();
        match ingest::collect(&paths) {
            Ok(files) => {
                for f in files {
                    if !self.inputs.contains(&f) {
                        self.inputs.push(f);
                    }
                }
            }
            Err(e) => self.status = (format!("{e:#}"), ERR),
        }
        let added = self.inputs.len() - before;
        if added == 0 && !paths.is_empty() {
            self.status = ("Aucune photo ni vidéo reconnue dans ce qui a été ajouté.".into(), ERR);
        } else if added > 0 {
            self.status = (format!("{added} fichier(s) ajouté(s)."), TEXT_WEAK);
        }
        if !self.output_chosen && self.output.is_none() {
            if let Some(first) = paths.first() {
                let base = if first.is_dir() { first.clone() } else { first.with_extension("") };
                let name = format!("{}_3d", base.file_name().map(|s| s.to_string_lossy()).unwrap_or("scan".into()));
                self.output = Some(base.parent().unwrap_or(Path::new(".")).join(name));
            }
        }
    }

    fn counts(&self) -> (usize, usize, usize) {
        let mut c = (0, 0, 0);
        for f in &self.inputs {
            match ingest::classify(f) {
                Some(Kind::Image) => c.0 += 1,
                Some(Kind::Raw) => c.1 += 1,
                Some(Kind::Video) => c.2 += 1,
                None => {}
            }
        }
        c
    }

    fn start(&mut self) {
        if self.busy.is_some() || self.inputs.is_empty() {
            return;
        }
        let Some(output) = self.output.clone() else {
            self.status = ("Choisis un dossier de sortie.".into(), ERR);
            return;
        };
        self.check_tools();
        if !self.missing.is_empty() {
            self.status = ("Il manque des outils : voir la section « Outils ».".into(), ERR);
            return;
        }
        let mut opts = self.opts.clone();
        opts.inputs = self.inputs.clone();
        opts.output = output;
        opts.ingest.fps = if self.fps_auto { None } else { Some(self.fps) };
        self.cancel = Arc::new(AtomicBool::new(false));
        self.busy = Some(Instant::now());
        self.step = None;
        self.progress = 0.0;
        self.log.clear();
        self.result = None;
        let (tx, ctx, cancel) = (self.tx.clone(), self.ctx.clone(), self.cancel.clone());
        std::thread::spawn(move || {
            let mut on = |e: Event| {
                let m = match e {
                    Event::Step(i) => Msg::Step(i),
                    Event::Progress(p) => Msg::Progress(p),
                    Event::Log(l) | Event::Tool(l) => Msg::Log(l),
                };
                tx.send(m).ok();
                ctx.request_repaint();
            };
            let msg = match videomesh::run_pipeline(&opts, &cancel, &mut on) {
                Ok(o) => Msg::Done(o),
                Err(e) => Msg::Error(format!("{e:#}")),
            };
            tx.send(msg).ok();
            ctx.request_repaint();
        });
    }

    fn load_preview(&mut self, ply_path: PathBuf, _info: Option<()>) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let msg = match ply::read_ply(&ply_path) {
                Ok(m) => {
                    let dir = ply_path.parent().unwrap_or(Path::new(".")).to_path_buf();
                    let tex: Vec<Arc<Image>> = m
                        .textures
                        .iter()
                        .filter_map(|t| image::open(dir.join(t)).ok().map(|i| Arc::new(i.to_rgba8())))
                        .collect();
                    Msg::Preview(m, tex)
                }
                Err(e) => Msg::Error(format!("Aperçu impossible : {e:#}")),
            };
            tx.send(msg).ok();
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Step(i) => {
                    self.step = Some(i);
                    self.progress = 0.0;
                }
                Msg::Progress(p) => self.progress = p,
                Msg::Log(l) => {
                    self.log.push(l);
                    if self.log.len() > 5000 {
                        self.log.drain(..1000);
                    }
                }
                Msg::Done(o) => {
                    self.status = (format!("Terminé en {} : {}", fmt_secs(o.seconds), o.mesh.display()), OK);
                    self.result = Some(ResultInfo {
                        mesh: o.mesh.clone(),
                        images: o.images,
                        registered: o.registered,
                        seconds: o.seconds,
                        vertices: 0,
                        triangles: 0,
                    });
                    self.busy = None;
                    self.step = Some(STEPS.len());
                    if o.preview.extension().is_some_and(|e| e.eq_ignore_ascii_case("ply")) {
                        self.load_preview(o.preview, None);
                    }
                }
                Msg::Preview(m, tex) => {
                    if let Some(r) = &mut self.result {
                        r.vertices = m.positions.len();
                        r.triangles = m.faces.len();
                    }
                    self.viewer.set_mesh(Some((&m, &tex)));
                    self.viewer.reset_camera();
                }
                Msg::Error(e) => {
                    self.busy = None;
                    self.status =
                        if e == "Annulé" { ("Reconstruction annulée.".into(), TEXT_WEAK) } else { (e, ERR) };
                }
            }
        }
    }

    // ------------------------------------------------------------------ interface

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            logo(ui);
            ui.label(RichText::new("video-mesh").strong().size(15.0).color(Color32::WHITE));
            ui.add_space(12.0);
            let free = self.busy.is_none();
            if ui
                .add_enabled(free, egui::Button::new("Photos…"))
                .on_hover_text("JPEG, PNG, TIFF, RAW… (Ctrl+O)")
                .clicked()
            {
                self.pick_files(false);
            }
            if ui.add_enabled(free, egui::Button::new("Vidéos…")).on_hover_text("MP4, MOV, MXF…").clicked() {
                self.pick_files(true);
            }
            if ui
                .add_enabled(free, egui::Button::new("Dossier…"))
                .on_hover_text("Toutes les photos et vidéos du dossier")
                .clicked()
            {
                if let Some(d) = rfd::FileDialog::new().set_title("Ajouter un dossier").pick_folder() {
                    self.add_inputs(vec![d]);
                }
            }
            if let Some(r) = &self.result {
                ui.add_space(12.0);
                if ui.button("Ouvrir le dossier du résultat").clicked() {
                    open_in_file_manager(r.mesh.parent().unwrap_or(Path::new(".")));
                }
            }
        });
    }

    fn pick_files(&mut self, video: bool) {
        let mut d = rfd::FileDialog::new();
        d = if video {
            d.set_title("Ajouter des vidéos").add_filter("Vidéos", ingest::VIDEO_EXTS)
        } else {
            let mut all: Vec<&str> = ingest::IMAGE_EXTS.to_vec();
            all.extend_from_slice(ingest::RAW_EXTS);
            d.set_title("Ajouter des photos")
                .add_filter("Photos (JPEG, PNG, TIFF, RAW…)", &all)
                .add_filter("RAW", ingest::RAW_EXTS)
        };
        if let Some(files) = d.pick_files() {
            self.add_inputs(files);
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.toggle_value(&mut self.show_log, "Journal").on_hover_text("Sortie détaillée de COLMAP et OpenMVS");
            if ui.available_width() > 900.0 && self.viewer.has_mesh() {
                ui.label(
                    RichText::new(
                        "Glisser : tourner · Clic droit : déplacer · Molette : zoom · Double-clic : recentrer",
                    )
                    .color(TEXT_WEAK)
                    .small(),
                );
                ui.add_space(16.0);
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if let Some(t0) = &self.busy {
                    ui.spinner();
                    let step = self.step.map(|i| format!("{}/{} {}", i + 1, STEPS.len(), STEPS[i])).unwrap_or_default();
                    ui.label(format!("{step} · {}", fmt_secs(t0.elapsed().as_secs_f64())));
                    ui.add(egui::ProgressBar::new(self.progress).desired_width(160.0).desired_height(10.0));
                } else {
                    ui.add(egui::Label::new(RichText::new(&self.status.0).color(self.status.1)).truncate())
                        .on_hover_text(&self.status.0);
                }
            });
        });
    }

    fn properties(&mut self, ui: &mut egui::Ui) {
        let busy = self.busy.is_some();
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.add_space(6.0);
            section(ui, "Entrées", true, |ui| {
                let (img, raw, vid) = self.counts();
                if self.inputs.is_empty() {
                    ui.label(RichText::new("Aucun fichier").color(TEXT_WEAK));
                } else {
                    stat_row(ui, "Photos", &fmt_int(img));
                    if raw > 0 {
                        stat_row(ui, "Photos RAW", &fmt_int(raw));
                    }
                    stat_row(ui, "Vidéos", &fmt_int(vid));
                    let mut remove = None;
                    egui::ScrollArea::vertical().id_salt("liste").max_height(140.0).show(ui, |ui| {
                        for (i, f) in self.inputs.iter().enumerate() {
                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled(!busy, egui::Button::new("×").small())
                                    .on_hover_text("Retirer")
                                    .clicked()
                                {
                                    remove = Some(i);
                                }
                                ui.add(egui::Label::new(RichText::new(file_name(f)).color(TEXT_WEAK)).truncate())
                                    .on_hover_text(f.display().to_string());
                            });
                        }
                    });
                    if let Some(i) = remove {
                        self.inputs.remove(i);
                    }
                    if ui.add_enabled(!busy, egui::Button::new("Tout retirer")).clicked() {
                        self.inputs.clear();
                        if !self.output_chosen {
                            self.output = None;
                        }
                    }
                }
                if img + raw > 0 && img + raw < 20 && vid == 0 {
                    ui.label(
                        RichText::new("Conseil : 30 photos ou plus donnent de bien meilleurs résultats.")
                            .color(TEXT_WEAK)
                            .small(),
                    );
                }
            });

            ui.add_enabled_ui(!busy, |ui| {
                section(ui, "Sortie", true, |ui| {
                    match &self.output {
                        Some(o) => ui
                            .add(egui::Label::new(o.display().to_string()).truncate())
                            .on_hover_text(o.display().to_string()),
                        None => ui.label(RichText::new("Aucun dossier choisi").color(TEXT_WEAK)),
                    };
                    if ui.button("Choisir le dossier…").clicked() {
                        if let Some(d) = rfd::FileDialog::new().set_title("Dossier de sortie").pick_folder() {
                            self.output = Some(d);
                            self.output_chosen = true;
                        }
                    }
                    ui.add_space(4.0);
                    ui.label("Format du mesh");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.opts.format, Format::Obj, "OBJ")
                            .on_hover_text("OBJ + MTL + textures PNG (conseillé)");
                        ui.selectable_value(&mut self.opts.format, Format::Glb, "GLB")
                            .on_hover_text("glTF binaire, textures intégrées");
                        ui.selectable_value(&mut self.opts.format, Format::Ply, "PLY")
                            .on_hover_text("PLY texturé d'OpenMVS");
                    });
                });

                section(ui, "Qualité", true, |ui| {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.opts.quality, Quality::Draft, "Brouillon");
                        ui.selectable_value(&mut self.opts.quality, Quality::Normal, "Normale");
                        ui.selectable_value(&mut self.opts.quality, Quality::High, "Haute");
                    });
                    let hint = match self.opts.quality {
                        Quality::Draft => "Rapide, pour vérifier que la prise de vue fonctionne.",
                        Quality::Normal => "Bon compromis détail / temps.",
                        Quality::High => "Pleine résolution : beaucoup plus long et gourmand en mémoire.",
                    };
                    ui.label(RichText::new(hint).color(TEXT_WEAK).small());
                    ui.label("Taille max des textures");
                    ui.horizontal(|ui| {
                        for (n, l) in [(2048, "2K"), (4096, "4K"), (8192, "8K"), (16384, "16K")] {
                            ui.selectable_value(&mut self.opts.texture_size, n, l)
                                .on_hover_text(format!("{n} x {n} pixels"));
                        }
                    });
                });

                section(ui, "Vidéos", self.counts().2 > 0, |ui| {
                    ui.label("Nombre total d'images extraites");
                    ui.add(egui::Slider::new(&mut self.opts.ingest.max_frames, 30..=1500).logarithmic(true));
                    ui.checkbox(&mut self.fps_auto, "Cadence automatique")
                        .on_hover_text("Répartit les images régulièrement sur toute la durée");
                    ui.add_enabled_ui(!self.fps_auto, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Images par seconde");
                            ui.add(egui::DragValue::new(&mut self.fps).range(0.1..=60.0).speed(0.1));
                        });
                    });
                    ui.label(
                        RichText::new("La plus nette de chaque groupe de 3 images est gardée.")
                            .color(TEXT_WEAK)
                            .small(),
                    );
                });

                section(ui, "Avancé", false, |ui| {
                    ui.label("Appariement des images");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.opts.matcher, Matcher::Auto, "Auto");
                        ui.selectable_value(&mut self.opts.matcher, Matcher::Exhaustive, "Exhaustif");
                        ui.selectable_value(&mut self.opts.matcher, Matcher::Sequential, "Séquentiel")
                            .on_hover_text("Bien plus rapide pour une longue vidéo");
                    });
                    ui.label("Carte graphique (COLMAP)");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.opts.gpu, Gpu::Auto, "Auto");
                        ui.selectable_value(&mut self.opts.gpu, Gpu::On, "Oui");
                        ui.selectable_value(&mut self.opts.gpu, Gpu::Off, "Non");
                    });
                    ui.label("Réduction du mesh");
                    ui.add(egui::Slider::new(&mut self.opts.decimate, 0.05..=1.0).max_decimals(2))
                        .on_hover_text("1 = aucune réduction (conseillé si tu remesh ensuite)");
                    ui.label("Taille max des images");
                    ui.horizontal(|ui| {
                        for (n, l) in [(0, "Originale"), (4000, "4000"), (2000, "2000")] {
                            ui.selectable_value(&mut self.opts.ingest.max_size, n, l);
                        }
                    });
                    ui.checkbox(&mut self.opts.resume, "Reprendre là où ça s'est arrêté")
                        .on_hover_text("Saute les étapes déjà terminées dans le dossier de sortie");
                    ui.checkbox(&mut self.opts.keep_work, "Garder les fichiers intermédiaires");
                    if ui.button("Valeurs par défaut").clicked() {
                        let tools = self.opts.tools.clone();
                        self.opts = Options { tools, ..Options::default() };
                        self.fps_auto = true;
                    }
                });

                let ok = self.missing.is_empty();
                section(ui, if ok { "Outils ✔" } else { "Outils (à installer)" }, !ok, |ui| {
                    let rows: [(&str, Result<PathBuf, String>); 3] = [
                        ("COLMAP", self.opts.tools.colmap().map_err(|e| e.to_string())),
                        ("OpenMVS", self.opts.tools.openmvs("TextureMesh").map_err(|e| e.to_string())),
                        ("ffmpeg", self.opts.tools.ffmpeg().map_err(|e| e.to_string())),
                    ];
                    let mut changed = false;
                    for (name, r) in rows {
                        ui.horizontal(|ui| {
                            match &r {
                                Ok(p) => ui
                                    .label(RichText::new(format!("✔ {name}")).color(OK))
                                    .on_hover_text(p.display().to_string()),
                                Err(e) => ui.label(RichText::new(format!("× {name}")).color(ERR)).on_hover_text(e),
                            };
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("Choisir…").clicked() {
                                    changed |= self.pick_tool(name);
                                }
                            });
                        });
                    }
                    if !ok {
                        ui.label(
                            RichText::new("Voir le README : liens de téléchargement de COLMAP, OpenMVS et ffmpeg.")
                                .color(TEXT_WEAK)
                                .small(),
                        );
                    }
                    if changed {
                        self.check_tools();
                    }
                });
            });

            ui.add_space(10.0);
            let w = ui.available_width();
            if busy {
                let btn = egui::Button::new(RichText::new("Annuler").strong().size(14.0).color(Color32::WHITE))
                    .fill(Color32::from_rgb(0x8a, 0x3a, 0x3c))
                    .min_size(egui::vec2(w, 34.0));
                if ui.add(btn).clicked() {
                    self.cancel.store(true, Ordering::Relaxed);
                }
            } else {
                let enabled = !self.inputs.is_empty();
                let btn =
                    egui::Button::new(RichText::new("Reconstruire en 3D").strong().size(14.0).color(Color32::WHITE))
                        .fill(if enabled { ACCENT } else { WIDGET })
                        .min_size(egui::vec2(w, 34.0));
                if ui.add_enabled(enabled, btn).on_hover_text("Ctrl+Entrée").clicked() {
                    self.start();
                }
            }

            if self.step.is_some() {
                ui.add_space(10.0);
                section(ui, "Étapes", true, |ui| {
                    let cur = self.step.unwrap_or(0);
                    for (i, s) in STEPS.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if i < cur || (i == cur && self.busy.is_none() && self.result.is_some()) {
                                ui.label(RichText::new("✔").color(OK));
                                ui.label(*s);
                            } else if i == cur && self.busy.is_some() {
                                ui.spinner();
                                ui.label(RichText::new(*s).strong());
                            } else if i == cur {
                                ui.label(RichText::new("×").color(ERR));
                                ui.label(*s);
                            } else {
                                ui.label(RichText::new("○").color(TEXT_WEAK));
                                ui.label(RichText::new(*s).color(TEXT_WEAK));
                            }
                        });
                    }
                });
            }

            if let Some(r) = &self.result {
                section(ui, "Résultat", true, |ui| {
                    stat_row(ui, "Images", &fmt_int(r.images));
                    if let Some(n) = r.registered {
                        stat_row(ui, "Positionnées", &fmt_int(n));
                    }
                    if r.triangles > 0 {
                        stat_row(ui, "Sommets", &fmt_int(r.vertices));
                        stat_row(ui, "Triangles", &fmt_int(r.triangles));
                    }
                    stat_row(ui, "Temps", &fmt_secs(r.seconds));
                    ui.add(egui::Label::new(RichText::new(file_name(&r.mesh)).strong()).truncate())
                        .on_hover_text(r.mesh.display().to_string());
                });
            }
        });
    }

    fn pick_tool(&mut self, name: &str) -> bool {
        let t = &mut self.opts.tools;
        match name {
            "OpenMVS" => {
                if let Some(d) = rfd::FileDialog::new().set_title("Dossier des programmes OpenMVS").pick_folder() {
                    t.openmvs_dir = Some(d);
                    return true;
                }
            }
            _ => {
                if let Some(f) = rfd::FileDialog::new().set_title(format!("Programme {name}")).pick_file() {
                    if name == "COLMAP" {
                        t.colmap = Some(f);
                    } else {
                        t.ffmpeg = Some(f);
                    }
                    return true;
                }
            }
        }
        false
    }

    fn viewport(&mut self, ui: &mut egui::Ui) {
        let rect = ui.available_rect_before_wrap();
        self.viewer.ui(ui, rect);

        if self.viewer.has_mesh() {
            let bar = egui::Rect::from_min_size(
                rect.left_top() + egui::vec2(10.0, 10.0),
                egui::vec2(rect.width() - 20.0, 30.0),
            );
            let mut child = ui.new_child(
                egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(0x26, 0x26, 0x29, 0xe6))
                .corner_radius(6)
                .inner_margin(egui::Margin::symmetric(6, 3))
                .show(&mut child, |ui| {
                    ui.horizontal(|ui| {
                        ui.toggle_value(&mut self.viewer.wireframe, "Fil de fer");
                        ui.add_enabled_ui(self.viewer.has_color(), |ui| {
                            ui.toggle_value(&mut self.viewer.show_color, "Texture");
                        });
                        if ui.button("Recentrer").clicked() {
                            self.viewer.reset_camera();
                        }
                    });
                });
        }

        if self.status.1 == ERR && self.busy.is_none() {
            let w = (rect.width() - 80.0).min(640.0);
            let card =
                egui::Rect::from_center_size(egui::pos2(rect.center().x, rect.top() + 90.0), egui::vec2(w, 10.0));
            let mut child =
                ui.new_child(egui::UiBuilder::new().max_rect(card).layout(egui::Layout::top_down(egui::Align::Min)));
            let mut close = false;
            egui::Frame::new()
                .fill(Color32::from_rgb(0x3a, 0x22, 0x24))
                .stroke(egui::Stroke::new(1.0, ERR))
                .corner_radius(6)
                .inner_margin(egui::Margin::same(10))
                .show(&mut child, |ui| {
                    ui.set_width(w - 20.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Impossible de continuer").strong().color(ERR));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            close = ui.small_button("Fermer").clicked();
                        });
                    });
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        ui.add(egui::Label::new(&self.status.0).wrap());
                    });
                });
            if close {
                self.status = (String::new(), TEXT_WEAK);
            }
        }
        if !self.viewer.has_mesh() {
            let text = if self.busy.is_some() {
                let step = self.step.map(|i| STEPS[i]).unwrap_or("Démarrage");
                format!("{step}…\nLe mesh texturé s'affichera ici à la fin.")
            } else {
                "Glisse ici des photos, des vidéos ou un dossier\nou clique sur « Photos… » / « Vidéos… »".to_string()
            };
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                text,
                egui::FontId::proportional(18.0),
                Color32::from_rgb(0xa0, 0xa0, 0xa8),
            );
        }
        if let Some(e) = self.viewer.error() {
            ui.painter().text(
                rect.center_bottom() - egui::vec2(0.0, 40.0),
                egui::Align2::CENTER_CENTER,
                format!("Erreur OpenGL : {e}"),
                egui::FontId::proportional(13.0),
                ERR,
            );
        }
    }

    fn log_panel(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
            let start = self.log.len().saturating_sub(1500);
            for l in &self.log[start..] {
                let col = if l.starts_with("==") { Color32::WHITE } else { TEXT_WEAK };
                ui.label(RichText::new(l).monospace().size(11.0).color(col));
            }
        });
    }

    fn shortcuts_and_drops(&mut self, ctx: &egui::Context) {
        let (open, run, dropped) = ctx.input(|i| {
            (
                i.modifiers.command && i.key_pressed(egui::Key::O),
                i.modifiers.command && i.key_pressed(egui::Key::Enter),
                i.raw
                    .dropped_files
                    .iter()
                    .map(|f| f.path().to_path_buf())
                    .filter(|p| !p.as_os_str().is_empty())
                    .collect::<Vec<_>>(),
            )
        });
        if open && self.busy.is_none() {
            self.pick_files(false);
        }
        if run {
            self.start();
        }
        if !dropped.is_empty() {
            self.add_inputs(dropped);
        }
    }

    /// Outil de développement : capture d'écran automatique (variable VIDEOMESH_GUI_SCREENSHOT).
    fn auto_screenshot(&mut self, ctx: &egui::Context) {
        let waiting = std::env::var_os("VIDEOMESH_GUI_PREVIEW").is_some() && !self.viewer.has_mesh();
        let Some((path, frames)) = &mut self.auto_screenshot else { return };
        ctx.request_repaint();
        if waiting {
            return;
        }
        *frames += 1;
        if *frames == 40 {
            let path = path.clone();
            let ctx2 = ctx.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                let mut ppm = format!("P6 {} {} 255\n", img.size[0], img.size[1]).into_bytes();
                for p in &img.pixels {
                    ppm.extend_from_slice(&[p.r(), p.g(), p.b()]);
                }
                std::fs::write(&path, ppm).ok();
                ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
            })));
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll();
        self.shortcuts_and_drops(ctx);
        if self.busy.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        self.auto_screenshot(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("barre")
            .exact_size(38.0)
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(10, 4)))
            .show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("etat")
            .exact_size(28.0)
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(10, 2)))
            .show(ui, |ui| self.status_bar(ui));
        if self.show_log {
            egui::Panel::bottom("journal")
                .resizable(true)
                .default_size(200.0)
                .frame(egui::Frame::new().fill(Color32::from_rgb(0x1a, 0x1a, 0x1c)).inner_margin(egui::Margin::same(6)))
                .show(ui, |ui| self.log_panel(ui));
        }
        egui::Panel::right("proprietes")
            .default_size(310.0)
            .size_range(260.0..=480.0)
            .frame(egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::symmetric(10, 4)))
            .show(ui, |ui| self.properties(ui));
        egui::CentralPanel::no_frame().show(ui, |ui| self.viewport(ui));
    }

    fn clear_color(&self, _v: &egui::Visuals) -> [f32; 4] {
        [0.11, 0.11, 0.12, 1.0]
    }
}

// ---------------------------------------------------------------------- petits outils

/// Section repliable façon « panneau » Blender.
fn section(ui: &mut egui::Ui, title: &str, open: bool, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(SECTION).corner_radius(6).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::CollapsingHeader::new(RichText::new(title).strong())
            .id_salt(title.split(' ').next().unwrap_or(title))
            .default_open(open)
            .show_unindented(ui, |ui| {
                ui.add_space(2.0);
                add(ui);
            });
    });
    ui.add_space(6.0);
}

/// Petit logo : un cube vu en perspective, trois faces.
fn logo(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
    let p = ui.painter();
    let c = rect.center();
    let (w, h) = (8.0, 4.5);
    let top = [c + egui::vec2(0.0, -9.0), c + egui::vec2(w, -h), c, c + egui::vec2(-w, -h)];
    let left = [c + egui::vec2(-w, -h), c, c + egui::vec2(0.0, 9.0), c + egui::vec2(-w, h)];
    let right = [c, c + egui::vec2(w, -h), c + egui::vec2(w, h), c + egui::vec2(0.0, 9.0)];
    for (pts, col) in
        [(top, Color32::from_rgb(0x8f, 0xb4, 0xe8)), (left, ACCENT), (right, Color32::from_rgb(0x35, 0x58, 0x8c))]
    {
        p.add(egui::Shape::convex_polygon(pts.to_vec(), col, egui::Stroke::NONE));
    }
}

fn stat_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).color(TEXT_WEAK));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(value));
    });
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 12345 -> "12 345"
fn fmt_int(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('\u{202f}');
        }
        out.push(c);
    }
    out
}

fn fmt_secs(s: f64) -> String {
    if s < 60.0 {
        format!("{s:.0} s")
    } else if s < 3600.0 {
        format!("{} min {:02} s", (s / 60.0) as u64, (s % 60.0) as u64)
    } else {
        format!("{} h {:02} min", (s / 3600.0) as u64, ((s % 3600.0) / 60.0) as u64)
    }
}

fn open_in_file_manager(dir: &Path) {
    let cmd = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(cmd).arg(dir).spawn().ok();
}
