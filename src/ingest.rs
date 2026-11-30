//! Préparation des entrées : photos (JPEG, PNG, TIFF, RAW…) et vidéos (MP4, MOV, MXF…).
//!
//! Chaque image est rangée dans un sous-dossier par « caméra » (même boîtier, même focale,
//! même taille ; une vidéo = une caméra). COLMAP est lancé avec `single_camera_per_folder`
//! pour que ces images partagent leur calibration. L'orientation EXIF est appliquée aux
//! pixels, car COLMAP l'ignore.

use crate::tools::{ToolPaths, hide_console, run};
use anyhow::{Context, Result, bail};
use image::{DynamicImage, ImageDecoder, ImageReader};
use rayon::prelude::*;
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

pub const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "jpe", "png", "tif", "tiff", "bmp", "webp"];
pub const RAW_EXTS: &[&str] = &[
    "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "dng", "raf", "orf", "rw2", "pef", "srw", "3fr", "iiq",
    "mos", "mrw", "erf", "kdc", "dcr", "rwl", "x3f",
];
pub const VIDEO_EXTS: &[&str] =
    &["mp4", "m4v", "mov", "mxf", "avi", "mkv", "mts", "m2ts", "ts", "mpg", "mpeg", "webm", "wmv", "flv", "3gp", "dv"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image,
    Raw,
    Video,
}

pub fn classify(p: &Path) -> Option<Kind> {
    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
    if RAW_EXTS.contains(&ext.as_str()) {
        Some(Kind::Raw)
    } else if IMAGE_EXTS.contains(&ext.as_str()) {
        Some(Kind::Image)
    } else if VIDEO_EXTS.contains(&ext.as_str()) {
        Some(Kind::Video)
    } else {
        None
    }
}

/// Développe les dossiers (récursivement), garde les fichiers reconnus, sans doublons.
pub fn collect(inputs: &[PathBuf]) -> Result<Vec<PathBuf>> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?.filter_map(|e| e.ok().map(|e| e.path())).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                walk(&p, out)?;
            } else if classify(&p).is_some() {
                out.push(p);
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    for p in inputs {
        if p.is_dir() {
            walk(p, &mut files)?;
        } else if p.is_file() {
            if classify(p).is_some() {
                files.push(p.clone());
            }
        } else {
            bail!("Entrée introuvable : {}", p.display());
        }
    }
    let mut seen = std::collections::HashSet::new();
    files.retain(|f| seen.insert(f.canonicalize().unwrap_or_else(|_| f.clone())));
    Ok(files)
}

#[derive(Clone, Debug)]
pub struct IngestOptions {
    /// Images extraites par seconde de vidéo (None = automatique selon `max_frames`).
    pub fps: Option<f64>,
    /// Nombre total d'images tirées des vidéos.
    pub max_frames: usize,
    /// Grand côté maximal des images converties (0 = taille d'origine).
    pub max_size: u32,
}

impl Default for IngestOptions {
    fn default() -> Self {
        IngestOptions { fps: None, max_frames: 300, max_size: 0 }
    }
}

#[derive(Debug, Default)]
pub struct IngestResult {
    pub num_images: usize,
    pub num_photos: usize,
    pub num_videos: usize,
    /// Dossier (caméra) -> nombre d'images.
    pub groups: BTreeMap<String, usize>,
    /// Une seule vidéo et rien d'autre : l'appariement séquentiel est possible.
    pub sequential: bool,
    pub skipped: Vec<String>,
}

fn safe(name: &str) -> String {
    let s: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect();
    if s.is_empty() { "x".into() } else { s }
}

fn hash(s: &str) -> String {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    format!("{:08x}", h.finish() as u32)
}

fn unique(p: PathBuf) -> PathBuf {
    if !p.exists() {
        return p;
    }
    let stem = p.file_stem().unwrap().to_string_lossy().into_owned();
    let ext = p.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    (1..).map(|i| p.with_file_name(format!("{stem}_{i}.{ext}"))).find(|c| !c.exists()).unwrap()
}

/// Infos EXIF utiles : (clé caméra, orientation).
fn exif_info(path: &Path, w: u32, h: u32) -> (Option<String>, u32) {
    let Ok(file) = std::fs::File::open(path) else { return (None, 1) };
    let Ok(ex) = exif::Reader::new().read_from_container(&mut std::io::BufReader::new(file)) else { return (None, 1) };
    let get = |t| ex.get_field(t, exif::In::PRIMARY).map(|f| f.display_value().to_string());
    let orient = ex.get_field(exif::Tag::Orientation, exif::In::PRIMARY).and_then(|f| f.value.get_uint(0)).unwrap_or(1);
    let key =
        match (get(exif::Tag::Model), get(exif::Tag::FocalLength).or_else(|| get(exif::Tag::FocalLengthIn35mmFilm))) {
            (Some(model), Some(focal)) => {
                Some(format!("{}|{model}|{focal}|{w}x{h}", get(exif::Tag::Make).unwrap_or_default()))
            }
            _ => None,
        };
    (key, orient)
}

fn resize(img: DynamicImage, max: u32) -> DynamicImage {
    if max > 0 && img.width().max(img.height()) > max {
        img.resize(max, max, image::imageops::FilterType::Lanczos3)
    } else {
        img
    }
}

fn save_jpeg(img: &DynamicImage, dst: &Path) -> Result<()> {
    let rgb = img.to_rgb8();
    let f = std::io::BufWriter::new(std::fs::File::create(dst)?);
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(f, 95);
    rgb.write_with_encoder(enc)?;
    Ok(())
}

/// Photo classique. Un JPEG déjà droit et à la bonne taille est copié tel quel (EXIF conservé,
/// COLMAP en tire la focale) ; le reste est décodé, redressé et réencodé.
fn ingest_photo(src: &Path, out: &Path, max_size: u32) -> Result<String> {
    let reader = ImageReader::open(src)?.with_guessed_format()?;
    let mut dec = reader.into_decoder()?;
    let (w, h) = dec.dimensions();
    let orientation = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let (key, _) = exif_info(src, w, h);
    let group = match key {
        Some(k) => format!("cam_{}", hash(&k)),
        None => format!("img_{}", safe(&src.file_stem().unwrap_or_default().to_string_lossy())),
    };
    let dir = out.join(&group);
    std::fs::create_dir_all(&dir)?;
    let dst = unique(dir.join(format!("{}.jpg", safe(&src.file_stem().unwrap_or_default().to_string_lossy()))));
    let is_jpeg = matches!(classify_ext(src).as_deref(), Some("jpg" | "jpeg" | "jpe"));
    let fits = max_size == 0 || w.max(h) <= max_size;
    if is_jpeg && orientation == image::metadata::Orientation::NoTransforms && fits {
        std::fs::copy(src, &dst)?;
    } else {
        let mut img = DynamicImage::from_decoder(dec)?;
        img.apply_orientation(orientation);
        save_jpeg(&resize(img, max_size), &dst)?;
    }
    Ok(group)
}

fn classify_ext(p: &Path) -> Option<String> {
    p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase())
}

/// Fichier RAW : développement (balance des blancs boîtier, sRGB), puis rotation.
fn ingest_raw(src: &Path, out: &Path, max_size: u32) -> Result<String> {
    use rawler::decoders::RawDecodeParams;
    let params = RawDecodeParams::default();
    let rawfile = rawler::rawsource::RawSource::new(src)?;
    let decoder = rawler::get_decoder(&rawfile)?;
    let meta = decoder.raw_metadata(&rawfile, &params).ok();
    let mut img = rawler::analyze::raw_to_srgb(src, &params).map_err(|e| anyhow::anyhow!("{e}"))?;
    let orient = meta.as_ref().and_then(|m| m.exif.orientation).unwrap_or(1);
    if let Some(o) = image::metadata::Orientation::from_exif(orient as u8) {
        img.apply_orientation(o);
    }
    let key = meta.as_ref().map(|m| {
        let f = m.exif.focal_length.as_ref().map(|r| format!("{r:?}")).unwrap_or_default();
        format!("{}|{}|{f}|{}x{}", m.make, m.model, img.width(), img.height())
    });
    let group = format!("raw_{}", hash(&key.unwrap_or_else(|| src.display().to_string())));
    let dir = out.join(&group);
    std::fs::create_dir_all(&dir)?;
    let dst = unique(dir.join(format!("{}.jpg", safe(&src.file_stem().unwrap_or_default().to_string_lossy()))));
    save_jpeg(&resize(img, max_size), &dst)?;
    Ok(group)
}

// ------------------------------------------------------------------------------- vidéo

#[derive(Debug, Default)]
pub struct VideoInfo {
    pub fps: f64,
    pub duration: Option<f64>,
}

pub fn probe(tools: &ToolPaths, src: &Path) -> Result<VideoInfo> {
    let mut cmd = Command::new(tools.ffprobe()?);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=avg_frame_rate,duration:format=duration",
        "-of",
        "json",
    ])
    .arg(src);
    hide_console(&mut cmd);
    let out = cmd.output().context("ffprobe")?;
    if !out.status.success() {
        bail!("ffprobe ne sait pas lire {} : {}", src.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let st = &v["streams"][0];
    let rate = st["avg_frame_rate"].as_str().unwrap_or("0/1");
    let (n, d) = rate.split_once('/').unwrap_or((rate, "1"));
    let fps = n.parse::<f64>().unwrap_or(0.0) / d.parse::<f64>().unwrap_or(1.0).max(1e-9);
    let dur = st["duration"].as_str().or(v["format"]["duration"].as_str()).and_then(|s| s.parse().ok());
    Ok(VideoInfo { fps: if fps.is_finite() { fps } else { 0.0 }, duration: dur })
}

/// Netteté : variance du laplacien sur une version réduite en niveaux de gris.
pub fn sharpness(path: &Path) -> f64 {
    let Ok(img) = image::open(path) else { return 0.0 };
    let g = img.thumbnail(640, 640).to_luma8();
    let (w, h) = g.dimensions();
    if w < 3 || h < 3 {
        return 0.0;
    }
    let px = |x: u32, y: u32| g.get_pixel(x, y)[0] as f64;
    let (mut s, mut s2, mut n) = (0.0, 0.0, 0.0);
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let l = px(x - 1, y) + px(x + 1, y) + px(x, y - 1) + px(x, y + 1) - 4.0 * px(x, y);
            s += l;
            s2 += l * l;
            n += 1.0;
        }
    }
    s2 / n - (s / n).powi(2)
}

/// Extrait les images d'une vidéo dans son propre dossier. On extrait trois fois plus d'images
/// que nécessaire et on garde la plus nette de chaque groupe (moins de flou de bougé).
fn ingest_video(
    tools: &ToolPaths,
    src: &Path,
    out: &Path,
    fps: Option<f64>,
    max_frames: usize,
    max_size: u32,
    cancel: &AtomicBool,
    log: &mut dyn FnMut(&str),
) -> Result<(String, usize)> {
    let info = probe(tools, src)?;
    let fps = fps.unwrap_or_else(|| {
        let dur = info.duration.unwrap_or(60.0).max(0.1);
        (max_frames as f64 / dur).clamp(0.2, if info.fps > 0.0 { info.fps } else { 30.0 })
    });
    let mut over = 3usize;
    let mut ext_fps = fps * over as f64;
    if info.fps > 0.0 && ext_fps > info.fps {
        ext_fps = info.fps;
        over = ((ext_fps / fps).round() as usize).max(1);
    }
    let stem = safe(&src.file_stem().unwrap_or_default().to_string_lossy());
    let mut group = format!("vid_{stem}");
    let mut i = 1;
    while out.join(&group).exists() {
        group = format!("vid_{stem}_{i}");
        i += 1;
    }
    let dir = out.join(&group);
    let tmp = out.join(format!("{group}_tmp"));
    std::fs::create_dir_all(&tmp)?;

    let mut vf = vec!["yadif=deint=interlaced".to_string(), format!("fps={ext_fps:.6}")];
    if max_size > 0 {
        vf.push(format!("scale='if(gt(iw,ih),min({max_size},iw),-2)':'if(gt(iw,ih),-2,min({max_size},ih))'"));
    }
    vf.push("format=yuvj444p".into());
    log(&format!("Extraction des images de {} ({ext_fps:.2} img/s)", src.display()));
    let mut cmd = Command::new(tools.ffmpeg()?);
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-i"])
        .arg(src)
        .args(["-map", "0:v:0", "-vf", &vf.join(","), "-q:v", "2"])
        .arg(tmp.join("f_%06d.jpg"));
    run(&mut cmd, cancel, log)?;

    let mut frames: Vec<PathBuf> = std::fs::read_dir(&tmp)?.filter_map(|e| e.ok().map(|e| e.path())).collect();
    frames.sort();
    let best: Vec<PathBuf> = frames
        .par_chunks(over)
        .map(|c| {
            c.iter().map(|p| (sharpness(p), p)).max_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, p)| p.clone()).unwrap()
        })
        .collect();
    std::fs::create_dir_all(&dir)?;
    let mut kept = 0;
    for p in best.into_iter().take(max_frames) {
        kept += 1;
        std::fs::rename(&p, dir.join(format!("{kept:06}.jpg")))?;
    }
    std::fs::remove_dir_all(&tmp).ok();
    log(&format!("  {kept} images gardées"));
    Ok((group, kept))
}

// ------------------------------------------------------------------------------- tout

pub fn ingest(
    tools: &ToolPaths,
    files: &[PathBuf],
    out: &Path,
    opts: &IngestOptions,
    cancel: &AtomicBool,
    log: &mut dyn FnMut(&str),
) -> Result<IngestResult> {
    if files.is_empty() {
        bail!("Aucune photo ni vidéo reconnue dans les entrées.");
    }
    if out.exists() {
        std::fs::remove_dir_all(out)?;
    }
    std::fs::create_dir_all(out)?;
    let mut res = IngestResult::default();
    let photos: Vec<&PathBuf> = files.iter().filter(|f| classify(f) != Some(Kind::Video)).collect();
    let videos: Vec<&PathBuf> = files.iter().filter(|f| classify(f) == Some(Kind::Video)).collect();

    if !photos.is_empty() {
        log(&format!("Préparation de {} photo(s)…", photos.len()));
        let results: Vec<(String, Result<String>)> = photos
            .par_iter()
            .map(|f| {
                let r = if classify(f) == Some(Kind::Raw) {
                    ingest_raw(f, out, opts.max_size)
                } else {
                    ingest_photo(f, out, opts.max_size)
                };
                (f.display().to_string(), r)
            })
            .collect();
        for (name, r) in results {
            match r {
                Ok(g) => {
                    *res.groups.entry(g).or_default() += 1;
                    res.num_photos += 1;
                }
                Err(e) => {
                    log(&format!("Photo ignorée ({name}) : {e:#}"));
                    res.skipped.push(name);
                }
            }
        }
    }
    let per_video = if videos.is_empty() { 0 } else { (opts.max_frames / videos.len()).max(10) };
    for v in &videos {
        let (g, n) = ingest_video(tools, v, out, opts.fps, per_video, opts.max_size, cancel, log)?;
        res.groups.insert(g, n);
        res.num_videos += 1;
    }
    res.num_images = res.groups.values().sum();
    res.sequential = photos.is_empty() && videos.len() == 1;
    if res.num_images < 3 {
        bail!("Seulement {} image(s) exploitable(s) : il en faut au moins 3 (idéalement 30 ou plus).", res.num_images);
    }
    Ok(res)
}
