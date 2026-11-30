//! Pipeline complet : ingestion -> COLMAP (structure from motion) -> OpenMVS (nuage dense,
//! mesh, texture) -> export OBJ / GLB / PLY.

use crate::ingest::{self, IngestOptions};
use crate::ply;
use crate::tools::{ToolPaths, run};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Obj,
    Glb,
    Ply,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Obj => "obj",
            Format::Glb => "glb",
            Format::Ply => "ply",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Draft,
    Normal,
    High,
}

impl Quality {
    /// (niveau de réduction des images, résolution max) pour DensifyPointCloud.
    fn densify(self) -> (u32, u32) {
        match self {
            Quality::Draft => (2, 1600),
            Quality::Normal => (1, 2560),
            Quality::High => (0, 6000),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Matcher {
    Auto,
    Exhaustive,
    Sequential,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gpu {
    Auto,
    On,
    Off,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub inputs: Vec<PathBuf>,
    pub output: PathBuf,
    /// Dossier de travail (défaut : SORTIE/work).
    pub work: Option<PathBuf>,
    pub ingest: IngestOptions,
    pub format: Format,
    pub quality: Quality,
    pub matcher: Matcher,
    pub gpu: Gpu,
    /// Décimation du mesh dans ]0, 1], 1 = aucune.
    pub decimate: f32,
    pub texture_size: u32,
    pub resume: bool,
    pub keep_work: bool,
    pub tools: ToolPaths,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            inputs: Vec::new(),
            output: PathBuf::from("output"),
            work: None,
            ingest: IngestOptions::default(),
            format: Format::Obj,
            quality: Quality::Normal,
            matcher: Matcher::Auto,
            gpu: Gpu::Auto,
            decimate: 1.0,
            texture_size: 8192,
            resume: false,
            keep_work: true,
            tools: ToolPaths::default(),
        }
    }
}

/// Étapes, dans l'ordre (noms affichés).
pub const STEPS: [&str; 9] = [
    "Préparation des images",
    "Points clés",
    "Appariement",
    "Positions des caméras",
    "Correction des distorsions",
    "Import OpenMVS",
    "Nuage dense",
    "Mesh",
    "Texture",
];

/// Ce que le pipeline signale à l'interface.
pub enum Event {
    /// Début de l'étape n (index dans STEPS).
    Step(usize),
    /// Avancement dans l'étape en cours (0..1), quand l'outil l'indique.
    Progress(f32),
    /// Message de video-mesh.
    Log(String),
    /// Sortie brute d'un outil (COLMAP, OpenMVS, ffmpeg).
    Tool(String),
}

pub struct Outcome {
    pub mesh: PathBuf,
    /// PLY texturé d'OpenMVS (pour l'aperçu), avec ses textures à côté.
    pub preview: PathBuf,
    pub images: usize,
    pub registered: Option<usize>,
    pub seconds: f64,
}

pub fn run_pipeline(opts: &Options, cancel: &AtomicBool, on: &mut dyn FnMut(Event)) -> Result<Outcome> {
    let t0 = Instant::now();
    let work = opts.work.clone().unwrap_or_else(|| opts.output.join("work"));
    std::fs::create_dir_all(&work)?;
    let work = work.canonicalize()?;
    if !opts.resume {
        for e in std::fs::read_dir(&work)?.flatten() {
            if e.file_name().to_string_lossy().starts_with(".done_") {
                std::fs::remove_file(e.path()).ok();
            }
        }
    }
    let files = ingest::collect(&opts.inputs)?;
    if files.is_empty() {
        bail!("Aucune photo ni vidéo reconnue dans les entrées.");
    }
    let need_video = files.iter().any(|f| ingest::classify(f) == Some(ingest::Kind::Video));
    let missing = opts.tools.missing(need_video);
    if !missing.is_empty() {
        bail!("Outils manquants :\n  - {}\nVoir le README, section Installation.", missing.join("\n  - "));
    }
    let mut p = Run { o: opts, work, cancel, on };
    p.go(&files)?;
    let mesh = p.export()?;
    let (images, registered) = p.stats();
    let mut preview = p.mvs().join("textured.ply");
    if !opts.keep_work {
        preview = mesh.clone();
        std::fs::remove_dir_all(&p.work).ok();
    }
    Ok(Outcome { mesh, preview, images, registered, seconds: t0.elapsed().as_secs_f64() })
}

struct Run<'a> {
    o: &'a Options,
    work: PathBuf,
    cancel: &'a AtomicBool,
    on: &'a mut dyn FnMut(Event),
}

impl<'a> Run<'a> {
    fn images(&self) -> PathBuf {
        self.work.join("images")
    }
    fn db(&self) -> PathBuf {
        self.work.join("database.db")
    }
    fn sparse(&self) -> PathBuf {
        self.work.join("sparse")
    }
    fn dense(&self) -> PathBuf {
        self.work.join("dense")
    }
    fn mvs(&self) -> PathBuf {
        self.work.join("mvs")
    }

    fn log(&mut self, s: &str) {
        (self.on)(Event::Log(s.to_string()));
    }

    fn exec(&mut self, cmd: &mut Command) -> Result<()> {
        let cancel = self.cancel;
        let on = &mut *self.on;
        let mut cb = |l: &str| {
            if let Some(p) = parse_percent(l) {
                on(Event::Progress(p));
            }
            on(Event::Tool(l.to_string()));
        };
        run(cmd, cancel, &mut cb)
    }

    fn step(&mut self, idx: usize, f: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        let marker = self.work.join(format!(".done_{idx}"));
        (self.on)(Event::Step(idx));
        if self.o.resume && marker.exists() {
            self.log(&format!("== {} : déjà fait (reprise)", STEPS[idx]));
            return Ok(());
        }
        self.log(&format!("== {}", STEPS[idx]));
        let t = Instant::now();
        f(self)?;
        std::fs::write(&marker, b"ok")?;
        self.log(&format!("   {} terminé en {:.0} s", STEPS[idx], t.elapsed().as_secs_f64()));
        Ok(())
    }

    fn go(&mut self, files: &[PathBuf]) -> Result<()> {
        self.step(0, |r| r.ingest(files))?;
        self.step(1, |r| r.features())?;
        self.step(2, |r| r.matching())?;
        self.step(3, |r| r.mapping())?;
        self.step(4, |r| r.undistort())?;
        self.step(5, |r| r.mvs_import())?;
        self.step(6, |r| r.densify())?;
        self.step(7, |r| r.mesh())?;
        self.step(8, |r| r.texture())?;
        Ok(())
    }

    // ------------------------------------------------------------------ ingestion
    fn ingest(&mut self, files: &[PathBuf]) -> Result<()> {
        let out = self.images();
        let tools = self.o.tools.clone();
        let cancel = self.cancel;
        let on = &mut *self.on;
        let mut cb = |l: &str| on(Event::Log(l.to_string()));
        let res = ingest::ingest(&tools, files, &out, &self.o.ingest, cancel, &mut cb)?;
        self.log(&format!(
            "{} images prêtes ({} photo(s), {} vidéo(s), {} groupe(s) de caméra)",
            res.num_images,
            res.num_photos,
            res.num_videos,
            res.groups.len()
        ));
        std::fs::write(self.work.join("sequential"), if res.sequential { "1" } else { "0" })?;
        Ok(())
    }

    // ------------------------------------------------------------------ COLMAP
    fn colmap(&self) -> Result<Command> {
        Ok(Command::new(self.o.tools.colmap()?))
    }

    fn use_gpu(&self) -> &'static str {
        match self.o.gpu {
            Gpu::On => "1",
            Gpu::Off => "0",
            Gpu::Auto => {
                let h = self.o.tools.colmap_help(None);
                if h.contains("with CUDA") && !h.contains("without CUDA") { "1" } else { "0" }
            }
        }
    }

    /// Premier nom d'option accepté par cette version de COLMAP (ils changent selon les versions).
    fn colmap_opt(&self, cmd: &str, names: &[&'static str]) -> Option<&'static str> {
        let h = self.o.tools.colmap_help(Some(cmd));
        names.iter().copied().find(|n| h.contains(&format!("--{n} ")) || h.contains(&format!("--{n}\n")))
    }

    fn features(&mut self) -> Result<()> {
        std::fs::remove_file(self.db()).ok();
        let mut c = self.colmap()?;
        c.arg("feature_extractor").arg("--database_path").arg(self.db()).arg("--image_path").arg(self.images()).args([
            "--ImageReader.camera_model",
            "OPENCV",
            "--ImageReader.single_camera_per_folder",
            "1",
        ]);
        if let Some(o) = self.colmap_opt("feature_extractor", &["FeatureExtraction.use_gpu", "SiftExtraction.use_gpu"])
        {
            c.arg(format!("--{o}")).arg(self.use_gpu());
        }
        if let Some(o) =
            self.colmap_opt("feature_extractor", &["FeatureExtraction.max_image_size", "SiftExtraction.max_image_size"])
        {
            c.arg(format!("--{o}")).arg("3200");
        }
        self.exec(&mut c)
    }

    fn count_images(&self) -> usize {
        fn walk(d: &Path) -> usize {
            std::fs::read_dir(d)
                .map(|it| {
                    it.flatten()
                        .map(|e| {
                            let p = e.path();
                            if p.is_dir() { walk(&p) } else { (p.extension().is_some_and(|x| x == "jpg")) as usize }
                        })
                        .sum()
                })
                .unwrap_or(0)
        }
        walk(&self.images())
    }

    fn matching(&mut self) -> Result<()> {
        let n = self.count_images();
        let sequential = std::fs::read_to_string(self.work.join("sequential")).is_ok_and(|s| s.trim() == "1");
        let m = match self.o.matcher {
            Matcher::Exhaustive => "exhaustive",
            Matcher::Sequential => "sequential",
            Matcher::Auto if sequential && n > 120 => "sequential",
            Matcher::Auto => "exhaustive",
        };
        if m == "exhaustive" && n > 400 {
            self.log(&format!("{n} images : l'appariement exhaustif sera long (option séquentielle pour une vidéo)."));
        }
        self.log(&format!("Appariement {m} de {n} images"));
        let cmd = format!("{m}_matcher");
        let mut c = self.colmap()?;
        c.arg(&cmd).arg("--database_path").arg(self.db());
        if let Some(o) = self.colmap_opt(&cmd, &["FeatureMatching.use_gpu", "SiftMatching.use_gpu"]) {
            c.arg(format!("--{o}")).arg(self.use_gpu());
        }
        if m == "sequential" {
            c.args(["--SequentialMatching.overlap", "15"]);
        }
        self.exec(&mut c)
    }

    fn mapping(&mut self) -> Result<()> {
        let sparse = self.sparse();
        if sparse.exists() {
            std::fs::remove_dir_all(&sparse)?;
        }
        std::fs::create_dir_all(&sparse)?;
        let mut c = self.colmap()?;
        c.arg("mapper")
            .arg("--database_path")
            .arg(self.db())
            .arg("--image_path")
            .arg(self.images())
            .arg("--output_path")
            .arg(&sparse);
        self.exec(&mut c)?;
        let best = best_model(&sparse).context(
            "COLMAP n'a pu reconstruire aucune scène : pas assez de recouvrement entre les images, \
             images floues ou surface sans texture.",
        )?;
        let reg = registered(&best).unwrap_or(0);
        let total = self.count_images();
        self.log(&format!("Modèle retenu : {reg} / {total} images positionnées"));
        if reg * 2 < total {
            self.log("Attention : moins de la moitié des images ont pu être positionnées.");
        }
        std::fs::write(self.work.join("best_model"), best.file_name().unwrap().to_string_lossy().as_bytes())?;
        Ok(())
    }

    fn undistort(&mut self) -> Result<()> {
        let best = self.sparse().join(std::fs::read_to_string(self.work.join("best_model"))?.trim());
        if self.dense().exists() {
            std::fs::remove_dir_all(self.dense())?;
        }
        let mut c = self.colmap()?;
        c.arg("image_undistorter")
            .arg("--image_path")
            .arg(self.images())
            .arg("--input_path")
            .arg(best)
            .arg("--output_path")
            .arg(self.dense())
            .args(["--output_type", "COLMAP"]);
        self.exec(&mut c)
    }

    // ------------------------------------------------------------------ OpenMVS
    fn omvs(&mut self, tool: &str, args: &[&std::ffi::OsStr]) -> Result<()> {
        let mvs = self.mvs();
        std::fs::create_dir_all(&mvs)?;
        let mut c = Command::new(self.o.tools.openmvs(tool)?);
        c.args(args).arg("-w").arg(&mvs).current_dir(&mvs);
        self.exec(&mut c)
    }

    fn mvs_import(&mut self) -> Result<()> {
        let (dense, scene, imgs) = (self.dense(), self.mvs().join("scene.mvs"), self.dense().join("images"));
        self.omvs(
            "InterfaceCOLMAP",
            &[
                "-i".as_ref(),
                dense.as_os_str(),
                "-o".as_ref(),
                scene.as_os_str(),
                "--image-folder".as_ref(),
                imgs.as_os_str(),
            ],
        )
    }

    fn densify(&mut self) -> Result<()> {
        let (lvl, maxr) = self.o.quality.densify();
        let (i, o) = (self.mvs().join("scene.mvs"), self.mvs().join("scene_dense.mvs"));
        let (lvl, maxr) = (lvl.to_string(), maxr.to_string());
        self.omvs(
            "DensifyPointCloud",
            &[
                i.as_os_str(),
                "-o".as_ref(),
                o.as_os_str(),
                "--resolution-level".as_ref(),
                lvl.as_ref(),
                "--max-resolution".as_ref(),
                maxr.as_ref(),
            ],
        )
    }

    fn mesh(&mut self) -> Result<()> {
        let (i, o) = (self.mvs().join("scene_dense.mvs"), self.mvs().join("scene_mesh.ply"));
        let dec = self.o.decimate.clamp(0.01, 1.0).to_string();
        self.omvs(
            "ReconstructMesh",
            &[i.as_os_str(), "-o".as_ref(), o.as_os_str(), "--decimate".as_ref(), dec.as_ref()],
        )
    }

    fn texture(&mut self) -> Result<()> {
        let mvs = self.mvs();
        let (scene, mesh) = (mvs.join("scene_dense.mvs"), mvs.join("scene_mesh.ply"));
        // Toujours un PLY, converti ensuite dans le format demandé (et lu par l'aperçu 3D).
        let ty = "ply";
        let out = mvs.join(format!("textured.{ty}"));
        let ts = self.o.texture_size.to_string();
        self.omvs(
            "TextureMesh",
            &[
                scene.as_os_str(),
                "-m".as_ref(),
                mesh.as_os_str(),
                "-o".as_ref(),
                out.as_os_str(),
                "--export-type".as_ref(),
                ty.as_ref(),
                "--max-texture-size".as_ref(),
                ts.as_ref(),
            ],
        )
    }

    // ------------------------------------------------------------------ export
    fn export(&mut self) -> Result<PathBuf> {
        let mvs = self.mvs();
        let out = &self.o.output;
        std::fs::create_dir_all(out)?;
        let stem = "mesh";
        let result = match self.o.format {
            Format::Obj => {
                self.log("Export OBJ + MTL + textures…");
                let m = ply::read_ply(&mvs.join("textured.ply"))?;
                ply::write_obj(&m, &mvs, out, stem)?
            }
            Format::Glb => {
                self.log("Export GLB (textures intégrées)…");
                let m = ply::read_ply(&mvs.join("textured.ply"))?;
                let dst = out.join(format!("{stem}.glb"));
                ply::write_glb(&m, &mvs, &dst)?;
                dst
            }
            Format::Ply => {
                let dst = out.join(format!("{stem}.ply"));
                std::fs::copy(mvs.join("textured.ply"), &dst)?;
                for e in std::fs::read_dir(&mvs)?.flatten() {
                    let n = e.file_name().to_string_lossy().into_owned();
                    if n.starts_with("textured") && (n.ends_with(".png") || n.ends_with(".jpg")) {
                        // le PLY référence « textured0.png » : on garde le nom
                        std::fs::copy(e.path(), out.join(&n))?;
                    }
                }
                dst
            }
        };
        self.log(&format!("Résultat : {}", result.display()));
        Ok(result)
    }

    fn stats(&self) -> (usize, Option<usize>) {
        let best = std::fs::read_to_string(self.work.join("best_model")).ok();
        (self.count_images(), best.and_then(|b| registered(&self.sparse().join(b.trim()))))
    }
}

fn best_model(sparse: &Path) -> Option<PathBuf> {
    std::fs::read_dir(sparse)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("images.bin").is_file())
        .max_by_key(|p| registered(p).unwrap_or(0))
}

/// Nombre d'images positionnées dans un modèle COLMAP (en-tête de images.bin).
pub fn registered(model: &Path) -> Option<usize> {
    let mut b = [0u8; 8];
    use std::io::Read;
    std::fs::File::open(model.join("images.bin")).ok()?.read_exact(&mut b).ok()?;
    Some(u64::from_le_bytes(b) as usize)
}

/// Pourcentage affiché par OpenMVS : « Estimated depth-maps 12 (54.55%, 3s, ETA 2s)... »
fn parse_percent(line: &str) -> Option<f32> {
    let i = line.find("%,").or_else(|| line.find("%)"))?;
    let start = line[..i].rfind('(')? + 1;
    line[start..i].trim().parse::<f32>().ok().map(|p| (p / 100.0).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    #[test]
    fn percent() {
        assert_eq!(super::parse_percent("Estimated depth-maps 6 (54.55%, 3s, ETA 2s)..."), Some(0.5455));
        assert_eq!(super::parse_percent("Initialized views 11 (100%, 1s834ms)"), Some(1.0));
        assert_eq!(super::parse_percent("rien"), None);
    }
}
