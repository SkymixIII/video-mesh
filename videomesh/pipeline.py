"""Pipeline complet : ingestion -> COLMAP (SfM) -> OpenMVS (nuage dense, mesh, texture)."""

from __future__ import annotations

import logging
import shutil
import time
from dataclasses import dataclass
from pathlib import Path

from . import ingest as ing
from .tools import ToolError, Tools, run

log = logging.getLogger(__name__)

EXPORT_TYPES = ("obj", "glb", "gltf", "ply")


@dataclass
class Options:
    inputs: list[Path]
    output: Path
    work: Path | None = None
    fps: float | None = None
    max_frames: int = 300
    max_size: int = 3200
    matcher: str = "auto"  # auto | exhaustive | sequential
    gpu: str = "auto"  # auto | on | off
    quality: str = "normal"  # draft | normal | high
    export: str = "obj"
    decimate: float = 1.0
    texture_size: int = 8192
    resume: bool = False
    keep_work: bool = True
    threads: int = -1


# niveau de résolution OpenMVS (0 = pleine résolution, 1 = moitié, 2 = quart)
_QUALITY = {
    "draft": {"resolution_level": 2, "max_resolution": 1600},
    "normal": {"resolution_level": 1, "max_resolution": 2560},
    "high": {"resolution_level": 0, "max_resolution": 6000},
}


class Pipeline:
    def __init__(self, opts: Options, tools: Tools | None = None):
        self.o = opts
        self.t = tools or Tools()
        self.out = Path(opts.output)
        self.work = Path(opts.work) if opts.work else self.out / "work"
        self.log_file = self.work / "pipeline.log"

    # ----------------------------------------------------------------- étapes
    def _done(self, step: str) -> bool:
        return self.o.resume and (self.work / f".done_{step}").exists()

    def _mark(self, step: str) -> None:
        (self.work / f".done_{step}").write_text(time.strftime("%Y-%m-%d %H:%M:%S"))

    def _step(self, step: str, fn) -> None:
        if self._done(step):
            log.info("== %s : déjà fait, ignoré (--resume)", step)
            return
        log.info("== %s", step)
        t0 = time.time()
        fn()
        self._mark(step)
        log.info("   %s terminé en %.0f s", step, time.time() - t0)

    def run(self) -> Path:
        self.work.mkdir(parents=True, exist_ok=True)
        if not self.o.resume:
            for f in self.work.glob(".done_*"):
                f.unlink()
        files = ing.collect_inputs(self.o.inputs)
        need_video = any(ing.classify(f) == "video" for f in files)
        missing = self.t.check(need_video)
        if missing:
            raise ToolError("Outils manquants :\n  - " + "\n  - ".join(missing)
                            + "\nVoir le README (installation) ou utilisez l'image Docker.")

        self._step("ingest", self.ingest)
        self._step("features", self.features)
        self._step("matching", self.matching)
        self._step("mapping", self.mapping)
        self._step("undistort", self.undistort)
        self._step("mvs_import", self.mvs_import)
        self._step("densify", self.densify)
        self._step("mesh", self.mesh)
        self._step("texture", self.texture)
        result = self.collect()
        if not self.o.keep_work:
            shutil.rmtree(self.work, ignore_errors=True)
        return result

    # ----------------------------------------------------------------- ingestion
    @property
    def images(self) -> Path:
        return self.work / "images"

    def ingest(self) -> None:
        res = ing.ingest(self.o.inputs, self.images, fps=self.o.fps, max_frames=self.o.max_frames,
                         max_size=self.o.max_size, ffmpeg=_maybe(lambda: self.t.ffmpeg, "ffmpeg"),
                         ffprobe=_maybe(lambda: self.t.ffprobe, "ffprobe"))
        log.info("%d images prêtes (%d photo(s), %d vidéo(s), %d groupe(s) de caméra)",
                 res.num_images, res.num_photos, res.num_videos, len(res.groups))
        (self.work / "sequential").write_text("1" if res.sequential else "0")

    # ----------------------------------------------------------------- COLMAP
    @property
    def db(self) -> Path:
        return self.work / "database.db"

    def _use_gpu(self) -> str:
        if self.o.gpu == "on":
            return "1"
        if self.o.gpu == "off":
            return "0"
        return "1" if self.t.colmap_has_cuda() else "0"

    def features(self) -> None:
        if self.db.exists():
            self.db.unlink()
        gpu_opt = self.t.colmap_option("feature_extractor", "FeatureExtraction.use_gpu", "SiftExtraction.use_gpu")
        size_opt = self.t.colmap_option("feature_extractor", "SiftExtraction.max_image_size",
                                        "FeatureExtraction.max_image_size")
        thr_opt = self.t.colmap_option("feature_extractor", "FeatureExtraction.num_threads",
                                       "SiftExtraction.num_threads")
        cmd = [self.t.colmap, "feature_extractor", "--database_path", self.db, "--image_path", self.images,
               "--ImageReader.camera_model", "OPENCV", "--ImageReader.single_camera_per_folder", "1"]
        if gpu_opt:
            cmd += [f"--{gpu_opt}", self._use_gpu()]
        if size_opt:
            cmd += [f"--{size_opt}", str(self.o.max_size or 3200)]
        if thr_opt:
            cmd += [f"--{thr_opt}", str(self.o.threads)]
        run(cmd, self.log_file)

    def _matcher(self) -> str:
        if self.o.matcher != "auto":
            return self.o.matcher
        n = sum(1 for _ in self.images.rglob("*.jpg"))
        sequential = (self.work / "sequential").read_text().strip() == "1"
        if sequential and n > 120:
            return "sequential"
        if n > 400:
            log.warning("%d images : l'appariement exhaustif sera long. Utilisez --matcher sequential pour une vidéo.", n)
        return "exhaustive"

    def matching(self) -> None:
        m = self._matcher()
        log.info("Appariement : %s", m)
        cmd = [self.t.colmap, f"{m}_matcher", "--database_path", self.db]
        gpu_opt = self.t.colmap_option(f"{m}_matcher", "FeatureMatching.use_gpu", "SiftMatching.use_gpu")
        if gpu_opt:
            cmd += [f"--{gpu_opt}", self._use_gpu()]
        if m == "sequential":
            cmd += ["--SequentialMatching.overlap", "15"]
            if self.t.colmap_option("sequential_matcher", "SequentialMatching.quadratic_overlap"):
                cmd += ["--SequentialMatching.quadratic_overlap", "1"]
        run(cmd, self.log_file)

    @property
    def sparse(self) -> Path:
        return self.work / "sparse"

    def mapping(self) -> None:
        if self.sparse.exists():
            shutil.rmtree(self.sparse)
        self.sparse.mkdir()
        cmd = [self.t.colmap, "mapper", "--database_path", self.db, "--image_path", self.images,
               "--output_path", self.sparse]
        run(cmd, self.log_file)
        models = [d for d in self.sparse.iterdir() if (d / "images.bin").exists()]
        if not models:
            raise ToolError("COLMAP n'a pu reconstruire aucune scène : pas assez de recouvrement entre les images, "
                            "images trop floues ou surface sans texture.")
        best = max(models, key=lambda d: (d / "images.bin").stat().st_size)
        total = sum(1 for _ in self.images.rglob("*.jpg"))
        n = _count_registered(best)
        log.info("Modèle retenu : %s (%s/%d images positionnées, %d modèle(s) au total)",
                 best.name, n if n is not None else "?", total, len(models))
        (self.work / "best_model").write_text(best.name)

    @property
    def dense(self) -> Path:
        return self.work / "dense"

    def undistort(self) -> None:
        best = self.sparse / (self.work / "best_model").read_text().strip()
        if self.dense.exists():
            shutil.rmtree(self.dense)
        run([self.t.colmap, "image_undistorter", "--image_path", self.images, "--input_path", best,
             "--output_path", self.dense, "--output_type", "COLMAP"], self.log_file)

    # ----------------------------------------------------------------- OpenMVS
    @property
    def mvs(self) -> Path:
        return self.work / "mvs"

    def _omvs(self, tool: str, args: list) -> None:
        self.mvs.mkdir(exist_ok=True)
        cmd = [self.t.openmvs(tool), *args, "-w", self.mvs]
        if self.o.threads and self.o.threads > 0:
            cmd += ["--max-threads", str(self.o.threads)]
        run(cmd, self.log_file, cwd=self.mvs)

    def mvs_import(self) -> None:
        self._omvs("InterfaceCOLMAP", ["-i", self.dense.resolve(), "-o", (self.mvs / "scene.mvs").resolve(),
                                       "--image-folder", (self.dense / "images").resolve()])

    def densify(self) -> None:
        q = _QUALITY[self.o.quality]
        self._omvs("DensifyPointCloud", [(self.mvs / "scene.mvs").resolve(),
                                         "-o", (self.mvs / "scene_dense.mvs").resolve(),
                                         "--resolution-level", str(q["resolution_level"]),
                                         "--max-resolution", str(q["max_resolution"])])

    def mesh(self) -> None:
        args = [(self.mvs / "scene_dense.mvs").resolve(), "-o", (self.mvs / "scene_mesh.ply").resolve()]
        if self.o.decimate < 1.0:
            args += ["--decimate", str(self.o.decimate)]
        self._omvs("ReconstructMesh", args)

    def texture(self) -> None:
        export = "gltf" if self.o.export == "gltf" else self.o.export
        args = [(self.mvs / "scene_dense.mvs").resolve(), "-m", (self.mvs / "scene_mesh.ply").resolve(),
                "-o", (self.mvs / f"textured.{export}").resolve(), "--export-type", export]
        if self.o.texture_size:
            args += ["--max-texture-size", str(self.o.texture_size)]
        self._omvs("TextureMesh", args)

    # ----------------------------------------------------------------- résultat
    def collect(self) -> Path:
        self.out.mkdir(parents=True, exist_ok=True)
        produced = [f for f in self.mvs.glob("textured*") if f.suffix.lower() not in (".mvs", ".log", ".dmap")]
        if not produced:
            raise ToolError("TextureMesh n'a produit aucun fichier.")
        main = None
        for f in produced:
            dst = self.out / f.name
            shutil.copy2(f, dst)
            if f.suffix.lower() == "." + self.o.export:
                main = dst
        log.info("Résultat : %s", main or self.out)
        return main or self.out


def _maybe(fn, default: str) -> str:
    try:
        return fn()
    except ToolError:
        return default


def _count_registered(model: Path) -> int | None:
    import struct

    try:
        with open(model / "images.bin", "rb") as fh:
            return struct.unpack("<Q", fh.read(8))[0]
    except Exception:
        return None
