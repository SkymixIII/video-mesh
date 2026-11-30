"""Préparation des entrées : photos (JPEG, PNG, TIFF, RAW...) et vidéos (MP4, MOV, MXF...).

Tout est converti en JPEG 8 bits, orientation EXIF appliquée aux pixels (COLMAP
ignore le tag d'orientation), et rangé par « caméra » dans des sous-dossiers :
COLMAP est ensuite lancé avec ``single_camera_per_folder`` pour que toutes les
images d'un même appareil/objectif/focale partagent les mêmes intrinsèques.
"""

from __future__ import annotations

import hashlib
import json
import logging
import re
import shutil
import subprocess
from dataclasses import dataclass, field
from pathlib import Path

import numpy as np
from PIL import Image, ImageOps

log = logging.getLogger(__name__)

IMAGE_EXTS = {".jpg", ".jpeg", ".jpe", ".png", ".tif", ".tiff", ".bmp", ".webp", ".heic", ".heif"}
RAW_EXTS = {
    ".cr2", ".cr3", ".crw", ".nef", ".nrw", ".arw", ".srf", ".sr2", ".dng", ".raf", ".orf",
    ".rw2", ".pef", ".srw", ".x3f", ".3fr", ".iiq", ".mos", ".mrw", ".erf", ".kdc", ".dcr", ".rwl",
}
VIDEO_EXTS = {
    ".mp4", ".m4v", ".mov", ".mxf", ".avi", ".mkv", ".mts", ".m2ts", ".ts", ".mpg", ".mpeg",
    ".webm", ".wmv", ".flv", ".3gp", ".r3d", ".braw", ".dv",
}

JPEG_QUALITY = 95


@dataclass
class IngestResult:
    image_dir: Path
    num_images: int = 0
    num_videos: int = 0
    num_photos: int = 0
    groups: dict = field(default_factory=dict)  # dossier -> nb d'images
    sequential: bool = False  # True si uniquement des vidéos (matching séquentiel possible)


def classify(path: Path) -> str | None:
    ext = path.suffix.lower()
    if ext in RAW_EXTS:
        return "raw"
    if ext in IMAGE_EXTS:
        return "image"
    if ext in VIDEO_EXTS:
        return "video"
    return None


def collect_inputs(inputs: list[Path]) -> list[Path]:
    """Développe les dossiers (récursivement) et garde les fichiers reconnus, triés."""
    files: list[Path] = []
    for p in inputs:
        p = Path(p)
        if p.is_dir():
            files.extend(f for f in sorted(p.rglob("*")) if f.is_file() and classify(f))
        elif p.is_file():
            if classify(p):
                files.append(p)
            else:
                log.warning("Format non reconnu, ignoré : %s", p)
        else:
            raise FileNotFoundError(f"Entrée introuvable : {p}")
    # dédoublonnage en gardant l'ordre
    seen, out = set(), []
    for f in files:
        r = f.resolve()
        if r not in seen:
            seen.add(r)
            out.append(f)
    return out


def _safe(name: str) -> str:
    return re.sub(r"[^A-Za-z0-9_.-]+", "_", name).strip("_") or "x"


def _resize(img: Image.Image, max_size: int) -> Image.Image:
    if max_size and max(img.size) > max_size:
        img = img.copy()
        img.thumbnail((max_size, max_size), Image.LANCZOS)
    return img


def _to_rgb8(img: Image.Image) -> Image.Image:
    if img.mode in ("I;16", "I;16B", "I;16L", "I"):
        arr = np.asarray(img, dtype=np.float32)
        hi = float(arr.max()) or 1.0
        img = Image.fromarray(np.clip(arr / hi * 255.0, 0, 255).astype(np.uint8))
    if img.mode in ("RGBA", "LA", "P"):
        img = img.convert("RGBA")
        bg = Image.new("RGB", img.size, (0, 0, 0))
        bg.paste(img, mask=img.split()[-1])
        return bg
    return img.convert("RGB")


def _camera_key(img: Image.Image, src: Path) -> str:
    """Clé de regroupement par caméra (marque, modèle, focale, taille). Unique si EXIF absent."""
    try:
        exif = img.getexif()
        sub = exif.get_ifd(0x8769)
        make, model = exif.get(0x010F), exif.get(0x0110)
        focal = sub.get(0x920A) or sub.get(0xA405)
    except Exception:  # EXIF illisible
        make = model = focal = None
    if not (model and focal):
        return "img_" + _safe(src.stem)
    key = f"{make}|{model}|{float(focal):.2f}|{img.size[0]}x{img.size[1]}"
    return "cam_" + hashlib.md5(key.encode()).hexdigest()[:8]


def _save_jpeg(img: Image.Image, dst: Path, exif: bytes | None = None) -> None:
    dst.parent.mkdir(parents=True, exist_ok=True)
    kw = {"quality": JPEG_QUALITY, "subsampling": 0}
    if exif:
        kw["exif"] = exif
    img.save(dst, "JPEG", **kw)


def _clean_exif(img: Image.Image) -> bytes | None:
    """EXIF conservé (focale utile à COLMAP) mais orientation remise à 1."""
    try:
        exif = img.getexif()
        if not exif:
            return None
        exif[0x0112] = 1
        return exif.tobytes()
    except Exception:
        return None


def ingest_photo(src: Path, out_root: Path, max_size: int) -> Path:
    if src.suffix.lower() in (".heic", ".heif"):
        try:
            from pillow_heif import register_heif_opener

            register_heif_opener()
        except ImportError as e:
            raise RuntimeError("HEIC/HEIF : installez l'extra « pip install videomesh[heif] »") from e
    with Image.open(src) as im:
        im.load()
        key = _camera_key(im, src)
        img = ImageOps.exif_transpose(im)  # avant _clean_exif, qui modifie l'EXIF en cache
        exif = _clean_exif(im)
        img = _resize(_to_rgb8(img), max_size)
    dst = out_root / key / (_safe(src.stem) + ".jpg")
    _save_jpeg(img, _unique(dst), exif)
    return dst.parent


def ingest_raw(src: Path, out_root: Path, max_size: int) -> Path:
    import rawpy

    with rawpy.imread(str(src)) as raw:
        rgb = raw.postprocess(use_camera_wb=True, output_bps=8, no_auto_bright=False)
        sizes = raw.sizes
    img = _resize(Image.fromarray(rgb), max_size)
    # Pas d'EXIF exploitable via rawpy : on regroupe par dossier source + dimensions,
    # ce qui correspond en pratique à « même boîtier, même série ».
    key = "raw_" + hashlib.md5(f"{src.parent.resolve()}|{sizes.raw_width}x{sizes.raw_height}".encode()).hexdigest()[:8]
    dst = out_root / key / (_safe(src.stem) + ".jpg")
    _save_jpeg(img, _unique(dst))
    return dst.parent


def _unique(dst: Path) -> Path:
    if not dst.exists():
        return dst
    i = 1
    while True:
        cand = dst.with_name(f"{dst.stem}_{i}{dst.suffix}")
        if not cand.exists():
            return cand
        i += 1


# --------------------------------------------------------------------------- vidéo


def probe_video(path: Path, ffprobe: str = "ffprobe") -> dict:
    out = subprocess.run(
        [ffprobe, "-v", "error", "-select_streams", "v:0", "-show_entries",
         "stream=width,height,avg_frame_rate,nb_frames,duration:format=duration",
         "-of", "json", str(path)],
        capture_output=True, text=True, check=True,
    ).stdout
    data = json.loads(out)
    st = (data.get("streams") or [{}])[0]
    dur = st.get("duration") or data.get("format", {}).get("duration")
    num, _, den = (st.get("avg_frame_rate") or "0/1").partition("/")
    fps = float(num) / float(den or 1) if float(den or 1) else 0.0
    return {
        "width": st.get("width"),
        "height": st.get("height"),
        "fps": fps,
        "duration": float(dur) if dur not in (None, "N/A") else None,
    }


def sharpness(path: Path) -> float:
    """Variance du laplacien sur une version réduite en niveaux de gris (plus haut = plus net)."""
    with Image.open(path) as im:
        g = im.convert("L")
        g.thumbnail((640, 640))
        a = np.asarray(g, dtype=np.float32)
    lap = -4 * a[1:-1, 1:-1] + a[:-2, 1:-1] + a[2:, 1:-1] + a[1:-1, :-2] + a[1:-1, 2:]
    return float(lap.var())


def ingest_video(
    src: Path,
    out_root: Path,
    *,
    fps: float | None,
    max_frames: int,
    max_size: int,
    oversample: int = 3,
    ffmpeg: str = "ffmpeg",
    ffprobe: str = "ffprobe",
) -> tuple[Path, int]:
    """Extrait des images d'une vidéo dans son propre dossier (une caméra par vidéo).

    On extrait ``oversample`` fois plus d'images que nécessaire puis on garde la
    plus nette de chaque groupe, ce qui élimine l'essentiel du flou de bougé.
    """
    info = probe_video(src, ffprobe)
    if fps is None:
        dur = info["duration"] or 60.0
        fps = max(0.2, min(max_frames / dur, info["fps"] or 30.0))
    oversample = max(1, oversample)
    ext_fps = fps * oversample
    if info["fps"]:
        ext_fps = min(ext_fps, info["fps"])
        oversample = max(1, round(ext_fps / fps))

    dst = out_root / ("vid_" + _safe(src.stem))
    i = 1
    while dst.exists():
        dst = out_root / f"vid_{_safe(src.stem)}_{i}"
        i += 1
    tmp = dst.with_name(dst.name + "_tmp")
    tmp.mkdir(parents=True, exist_ok=True)

    vf = ["yadif=deint=interlaced", f"fps={ext_fps:.6f}"]
    if max_size:
        vf.append(f"scale='if(gt(iw,ih),min({max_size},iw),-2)':'if(gt(iw,ih),-2,min({max_size},ih))'")
    vf.append("format=yuvj444p")
    cmd = [ffmpeg, "-hide_banner", "-loglevel", "error", "-nostdin", "-i", str(src),
           "-map", "0:v:0", "-vf", ",".join(vf), "-q:v", "2", str(tmp / "f_%06d.jpg")]
    log.info("Extraction des images : %s (%.2f img/s)", src.name, ext_fps)
    subprocess.run(cmd, check=True)

    frames = sorted(tmp.glob("f_*.jpg"))
    dst.mkdir(parents=True, exist_ok=True)
    kept = 0
    for start in range(0, len(frames), oversample):
        chunk = frames[start:start + oversample]
        best = max(chunk, key=sharpness) if len(chunk) > 1 else chunk[0]
        kept += 1
        shutil.move(str(best), dst / f"{kept:06d}.jpg")
        if kept >= max_frames:
            break
    shutil.rmtree(tmp, ignore_errors=True)
    log.info("  %d images gardées pour %s", kept, src.name)
    return dst, kept


# --------------------------------------------------------------------------- tout


def ingest(
    inputs: list[Path],
    image_dir: Path,
    *,
    fps: float | None = None,
    max_frames: int = 300,
    max_size: int = 3200,
    ffmpeg: str = "ffmpeg",
    ffprobe: str = "ffprobe",
) -> IngestResult:
    files = collect_inputs(inputs)
    if not files:
        raise ValueError("Aucune photo ni vidéo reconnue dans les entrées.")
    if image_dir.exists():
        shutil.rmtree(image_dir)
    image_dir.mkdir(parents=True)
    res = IngestResult(image_dir=image_dir)

    videos = [f for f in files if classify(f) == "video"]
    photos = [f for f in files if classify(f) != "video"]
    per_video = max(10, max_frames // max(1, len(videos))) if videos else 0

    for f in photos:
        try:
            folder = ingest_raw(f, image_dir, max_size) if classify(f) == "raw" else ingest_photo(f, image_dir, max_size)
        except Exception as e:  # une photo illisible ne doit pas tout bloquer
            log.warning("Photo ignorée (%s) : %s", f.name, e)
            continue
        res.groups[folder.name] = res.groups.get(folder.name, 0) + 1
        res.num_photos += 1

    for f in videos:
        folder, n = ingest_video(f, image_dir, fps=fps, max_frames=per_video, max_size=max_size,
                                 ffmpeg=ffmpeg, ffprobe=ffprobe)
        res.groups[folder.name] = n
        res.num_videos += 1

    res.num_images = sum(res.groups.values())
    res.sequential = bool(videos) and not photos and len(videos) == 1
    if res.num_images < 3:
        raise ValueError(f"Seulement {res.num_images} image(s) exploitable(s) : il en faut au moins 3 (idéalement 30+).")
    return res
