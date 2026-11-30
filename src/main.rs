//! video-mesh : ligne de commande.

use clap::{Parser, ValueEnum};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use videomesh::ingest::IngestOptions;
use videomesh::tools::ToolPaths;
use videomesh::{Event, Format, Gpu, Matcher, Options, Quality, STEPS};

#[derive(Clone, Copy, ValueEnum)]
enum FormatArg {
    Obj,
    Glb,
    Ply,
}
#[derive(Clone, Copy, ValueEnum)]
enum QualityArg {
    Draft,
    Normal,
    High,
}
#[derive(Clone, Copy, ValueEnum)]
enum MatcherArg {
    Auto,
    Exhaustive,
    Sequential,
}
#[derive(Clone, Copy, ValueEnum)]
enum GpuArg {
    Auto,
    On,
    Off,
}

/// Reconstruit un mesh 3D texturé à partir de photos (JPEG, PNG, TIFF, RAW…) et/ou de vidéos
/// (MP4, MOV, MXF…).
#[derive(Parser)]
#[command(name = "video-mesh", version)]
struct Cli {
    /// Fichiers ou dossiers (parcourus récursivement)
    inputs: Vec<PathBuf>,
    /// Dossier de sortie
    #[arg(short, long, default_value = "output")]
    output: PathBuf,
    /// Format du mesh : obj (OBJ + MTL + textures), glb, ply
    #[arg(long, value_enum, default_value = "obj")]
    format: FormatArg,
    /// Précision du nuage dense : draft (rapide), normal, high (pleine résolution)
    #[arg(long, value_enum, default_value = "normal")]
    quality: QualityArg,
    /// Images extraites par seconde de vidéo (défaut : automatique selon --max-frames)
    #[arg(long)]
    fps: Option<f64>,
    /// Nombre total d'images tirées des vidéos
    #[arg(long, default_value_t = 300)]
    max_frames: usize,
    /// Grand côté max des images converties, en pixels (0 = taille d'origine)
    #[arg(long, default_value_t = 0)]
    max_size: u32,
    /// Appariement des images (sequential = bien plus rapide pour une longue vidéo)
    #[arg(long, value_enum, default_value = "auto")]
    matcher: MatcherArg,
    /// GPU pour COLMAP (auto = si COLMAP est compilé avec CUDA)
    #[arg(long, value_enum, default_value = "auto")]
    gpu: GpuArg,
    /// Facteur de décimation du mesh dans ]0, 1] (1 = aucune)
    #[arg(long, default_value_t = 1.0)]
    decimate: f32,
    /// Taille max de chaque texture
    #[arg(long, default_value_t = 8192)]
    texture_size: u32,
    /// Dossier de travail (défaut : SORTIE/work)
    #[arg(long)]
    work: Option<PathBuf>,
    /// Reprend après la dernière étape terminée
    #[arg(long)]
    resume: bool,
    /// Supprime le dossier de travail à la fin
    #[arg(long)]
    clean: bool,
    /// Exécutable COLMAP (ou variable VIDEOMESH_COLMAP)
    #[arg(long)]
    colmap: Option<PathBuf>,
    /// Dossier des exécutables OpenMVS (ou VIDEOMESH_OPENMVS_DIR)
    #[arg(long)]
    openmvs_dir: Option<PathBuf>,
    /// Exécutable ffmpeg (ou VIDEOMESH_FFMPEG)
    #[arg(long)]
    ffmpeg: Option<PathBuf>,
    /// Vérifie seulement que les outils sont trouvés
    #[arg(long)]
    check: bool,
    /// Affiche toute la sortie des outils
    #[arg(short, long)]
    verbose: bool,
}

fn main() {
    let cli = Cli::parse();
    let tools =
        ToolPaths { colmap: cli.colmap.clone(), openmvs_dir: cli.openmvs_dir.clone(), ffmpeg: cli.ffmpeg.clone() };
    if cli.check {
        let missing = tools.missing(true);
        for m in &missing {
            eprintln!("MANQUANT : {m}");
        }
        if missing.is_empty() {
            println!("Tous les outils sont disponibles.");
        }
        std::process::exit(if missing.is_empty() { 0 } else { 1 });
    }
    if cli.inputs.is_empty() {
        eprintln!("Indique au moins une photo, une vidéo ou un dossier (voir --help).");
        std::process::exit(2);
    }
    if !(cli.decimate > 0.0 && cli.decimate <= 1.0) {
        eprintln!("--decimate doit être dans ]0, 1]");
        std::process::exit(2);
    }
    let opts = Options {
        inputs: cli.inputs.clone(),
        output: cli.output.clone(),
        work: cli.work.clone(),
        ingest: IngestOptions { fps: cli.fps, max_frames: cli.max_frames, max_size: cli.max_size },
        format: match cli.format {
            FormatArg::Obj => Format::Obj,
            FormatArg::Glb => Format::Glb,
            FormatArg::Ply => Format::Ply,
        },
        quality: match cli.quality {
            QualityArg::Draft => Quality::Draft,
            QualityArg::Normal => Quality::Normal,
            QualityArg::High => Quality::High,
        },
        matcher: match cli.matcher {
            MatcherArg::Auto => Matcher::Auto,
            MatcherArg::Exhaustive => Matcher::Exhaustive,
            MatcherArg::Sequential => Matcher::Sequential,
        },
        gpu: match cli.gpu {
            GpuArg::Auto => Gpu::Auto,
            GpuArg::On => Gpu::On,
            GpuArg::Off => Gpu::Off,
        },
        decimate: cli.decimate,
        texture_size: cli.texture_size,
        resume: cli.resume,
        keep_work: !cli.clean,
        tools,
    };
    let t0 = std::time::Instant::now();
    let cancel = AtomicBool::new(false);
    let verbose = cli.verbose;
    let mut on = |e: Event| match e {
        Event::Step(i) => eprintln!("[{:>5.0} s] {}/{} {}", t0.elapsed().as_secs_f64(), i + 1, STEPS.len(), STEPS[i]),
        Event::Log(l) => eprintln!("{l}"),
        Event::Tool(l) => {
            if verbose {
                eprintln!("{l}");
            }
        }
        Event::Progress(_) => {}
    };
    match videomesh::run_pipeline(&opts, &cancel, &mut on) {
        Ok(o) => {
            println!(
                "\nMesh texturé : {}\n{} images, {} positionnées, {:.0} s",
                o.mesh.display(),
                o.images,
                o.registered.map(|r| r.to_string()).unwrap_or("?".into()),
                o.seconds
            );
        }
        Err(e) => {
            eprintln!("\nErreur : {e:#}\n(relance avec --resume pour reprendre après la dernière étape réussie)");
            std::process::exit(1);
        }
    }
}
