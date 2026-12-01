//! Localisation et exécution des outils externes : ffmpeg, COLMAP, OpenMVS.

use anyhow::{Context, Result, bail};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

pub const OPENMVS_TOOLS: [&str; 4] = ["InterfaceCOLMAP", "DensifyPointCloud", "ReconstructMesh", "TextureMesh"];

/// Emplacements usuels (installation OpenMVS par défaut, Docker, archives Windows).
const OPENMVS_DIRS: &[&str] = &[
    "/usr/local/bin/OpenMVS",
    "/usr/bin/OpenMVS",
    "/opt/openmvs/bin/OpenMVS",
    "/opt/openmvs/bin",
    r"C:\Program Files\OpenMVS",
    r"C:\OpenMVS",
];

/// Chemins des outils. Vide = recherche automatique (variables d'environnement, PATH,
/// dossier du programme, emplacements usuels).
#[derive(Clone, Debug, Default)]
pub struct ToolPaths {
    pub colmap: Option<PathBuf>,
    pub openmvs_dir: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
}

fn exe(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

/// Dossiers à côté de l'exécutable : permet de livrer les outils dans un sous-dossier `tools/`.
fn beside_exe() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        for sub in
            ["", "tools", "tools/colmap", "tools/colmap/bin", "tools/openmvs", "tools/ffmpeg", "tools/ffmpeg/bin"]
        {
            v.push(dir.join(sub));
        }
    }
    v
}

/// Dossiers des gestionnaires de paquets. Une appli lancée depuis le Finder ne reçoit pas
/// le PATH du terminal : on regarde donc aussi là où Homebrew installe COLMAP et ffmpeg.
fn common_dirs() -> Vec<PathBuf> {
    ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/opt/local/bin"].iter().map(PathBuf::from).collect()
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(exe(name))).find(|p| p.is_file())
}

fn find(name: &str, explicit: Option<&Path>, env: &str, extra: &[PathBuf]) -> Result<PathBuf> {
    let explicit = explicit.map(Path::to_path_buf).or_else(|| std::env::var_os(env).map(PathBuf::from));
    if let Some(p) = explicit {
        let p = if p.is_dir() { p.join(exe(name)) } else { p };
        if p.is_file() {
            return Ok(p);
        }
        bail!("{name} introuvable à l'emplacement indiqué : {}", p.display());
    }
    if let Some(p) = which(name) {
        return Ok(p);
    }
    for d in beside_exe().iter().chain(extra).chain(common_dirs().iter()) {
        for n in [exe(name), format!("{name}.bat")] {
            let p = d.join(n);
            if p.is_file() {
                return Ok(p);
            }
        }
    }
    bail!("{name} introuvable (ni dans le PATH, ni à côté du programme)")
}

impl ToolPaths {
    pub fn colmap(&self) -> Result<PathBuf> {
        // Sous Windows, l'archive officielle fournit COLMAP.bat qui règle le PATH des DLL.
        find("colmap", self.colmap.as_deref(), "VIDEOMESH_COLMAP", &[])
            .or_else(|_| find("COLMAP", self.colmap.as_deref(), "VIDEOMESH_COLMAP", &[]))
    }
    pub fn ffmpeg(&self) -> Result<PathBuf> {
        find("ffmpeg", self.ffmpeg.as_deref(), "VIDEOMESH_FFMPEG", &[])
    }
    pub fn ffprobe(&self) -> Result<PathBuf> {
        // ffprobe est toujours livré à côté de ffmpeg.
        let dir = self
            .ffmpeg
            .as_ref()
            .and_then(|p| if p.is_dir() { Some(p.clone()) } else { p.parent().map(Path::to_path_buf) });
        find("ffprobe", dir.as_deref(), "VIDEOMESH_FFPROBE", &[])
    }
    pub fn openmvs(&self, tool: &str) -> Result<PathBuf> {
        let mut extra: Vec<PathBuf> = OPENMVS_DIRS.iter().map(PathBuf::from).collect();
        // emplacement d'installation de scripts/build-openmvs-macos.sh
        if let Some(home) = std::env::var_os("HOME") {
            extra.insert(0, PathBuf::from(home).join(".local/openmvs/bin/OpenMVS"));
        }
        find(tool, self.openmvs_dir.as_deref(), "VIDEOMESH_OPENMVS_DIR", &extra)
    }

    /// Liste des outils manquants, en clair.
    pub fn missing(&self, need_video: bool) -> Vec<String> {
        let mut out = Vec::new();
        if let Err(e) = self.colmap() {
            out.push(format!("COLMAP : {e}"));
        }
        if need_video {
            if let Err(e) = self.ffmpeg() {
                out.push(format!("ffmpeg : {e}"));
            }
            if let Err(e) = self.ffprobe() {
                out.push(format!("ffprobe : {e}"));
            }
        }
        for t in OPENMVS_TOOLS {
            if let Err(e) = self.openmvs(t) {
                out.push(format!("OpenMVS : {e}"));
            }
        }
        out
    }

    /// Texte d'aide d'une commande COLMAP (sert à détecter les options selon la version).
    pub fn colmap_help(&self, cmd: Option<&str>) -> String {
        let Ok(c) = self.colmap() else { return String::new() };
        let mut command = Command::new(c);
        if let Some(cmd) = cmd {
            command.arg(cmd);
        }
        command.arg("-h");
        hide_console(&mut command);
        match command.output() {
            Ok(o) => String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr),
            Err(_) => String::new(),
        }
    }
}

#[cfg(windows)]
pub fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}
#[cfg(not(windows))]
pub fn hide_console(_cmd: &mut Command) {}

/// Lance une commande, transmet chaque ligne de sortie à `on_line`, et la tue si `cancel` passe à vrai.
/// Les lignes sont découpées aussi sur `\r` (barres de progression d'OpenMVS).
pub fn run(cmd: &mut Command, cancel: &AtomicBool, on_line: &mut dyn FnMut(&str)) -> Result<()> {
    let name = Path::new(cmd.get_program()).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let line = std::iter::once(cmd.get_program().to_string_lossy().into_owned())
        .chain(cmd.get_args().map(|a| quote(&a.to_string_lossy())))
        .collect::<Vec<_>>()
        .join(" ");
    on_line(&format!("$ {line}"));
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::null());
    hide_console(cmd);
    let mut child = cmd.spawn().with_context(|| format!("impossible de lancer {name}"))?;
    let (tx, rx) = mpsc::channel::<String>();
    let mut readers = Vec::new();
    for stream in [
        child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
        child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    {
        let tx = tx.clone();
        readers.push(std::thread::spawn(move || {
            let mut r = BufReader::new(stream);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                // lecture jusqu'à \n, puis découpage sur \r
                match r.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        for part in String::from_utf8_lossy(&buf).split('\r') {
                            let p = part.trim_end();
                            if !p.is_empty() {
                                tx.send(p.to_string()).ok();
                            }
                        }
                    }
                }
            }
        }));
    }
    drop(tx);
    let mut tail: Vec<String> = Vec::new();
    let mut push = |l: String, tail: &mut Vec<String>| {
        on_line(&l);
        tail.push(l);
        if tail.len() > 25 {
            tail.remove(0);
        }
    };
    let status = loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(l) => push(l, &mut tail),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(Duration::from_millis(50)),
        }
        if cancel.load(Ordering::Relaxed) {
            child.kill().ok();
            child.wait().ok();
            bail!("Annulé");
        }
        if let Some(s) = child.try_wait()? {
            break s;
        }
    };
    for r in readers {
        r.join().ok();
    }
    for l in rx.try_iter() {
        push(l, &mut tail);
    }
    if !status.success() {
        let tail: Vec<&str> = tail.iter().rev().take(12).rev().map(String::as_str).collect();
        bail!("{name} a échoué ({status}).\nDernières lignes :\n{}", tail.join("\n"));
    }
    Ok(())
}

fn quote(s: &str) -> String {
    if s.contains(' ') { format!("\"{s}\"") } else { s.to_string() }
}
