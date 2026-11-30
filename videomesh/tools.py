"""Localisation et exécution des outils externes (ffmpeg, COLMAP, OpenMVS)."""

from __future__ import annotations

import logging
import os
import shutil
import subprocess
import sys
from pathlib import Path

log = logging.getLogger(__name__)

OPENMVS_TOOLS = ("InterfaceCOLMAP", "DensifyPointCloud", "ReconstructMesh", "TextureMesh")

# Emplacements usuels des binaires OpenMVS (installation par défaut, Docker officiel, Windows)
_OPENMVS_DIRS = [
    "/usr/local/bin/OpenMVS",
    "/usr/bin/OpenMVS",
    "/opt/openmvs/bin/OpenMVS",
    "/opt/openmvs/bin",
    r"C:\Program Files\OpenMVS",
    r"C:\OpenMVS",
]


class ToolError(RuntimeError):
    pass


def _exe(name: str) -> str:
    return name + ".exe" if sys.platform == "win32" and not name.lower().endswith(".exe") else name


def find_tool(name: str, explicit: str | Path | None = None, extra_dirs: list[str] | None = None) -> str:
    """Retourne le chemin d'un exécutable ou lève ToolError avec un message d'aide."""
    if explicit:
        p = Path(explicit)
        if p.is_dir():
            p = p / _exe(name)
        if p.is_file():
            return str(p)
        raise ToolError(f"{name} introuvable à l'emplacement indiqué : {explicit}")
    found = shutil.which(name)
    if found:
        return found
    for d in extra_dirs or []:
        p = Path(d) / _exe(name)
        if p.is_file():
            return str(p)
    raise ToolError(f"{name} introuvable (ni dans le PATH ni dans {extra_dirs or []}).")


class Tools:
    def __init__(self, colmap: str | None = None, openmvs_dir: str | None = None,
                 ffmpeg: str | None = None, ffprobe: str | None = None):
        self._colmap = colmap or os.environ.get("VIDEOMESH_COLMAP")
        self._openmvs_dir = openmvs_dir or os.environ.get("VIDEOMESH_OPENMVS_DIR")
        self._ffmpeg = ffmpeg or os.environ.get("VIDEOMESH_FFMPEG")
        self._ffprobe = ffprobe or os.environ.get("VIDEOMESH_FFPROBE")
        self._cache: dict[str, str] = {}
        self._colmap_help: str | None = None

    @property
    def ffmpeg(self) -> str:
        return self._get("ffmpeg", self._ffmpeg)

    @property
    def ffprobe(self) -> str:
        return self._get("ffprobe", self._ffprobe)

    @property
    def colmap(self) -> str:
        return self._get("colmap", self._colmap)

    def openmvs(self, name: str) -> str:
        if name not in self._cache:
            self._cache[name] = find_tool(name, Path(self._openmvs_dir) / _exe(name) if self._openmvs_dir else None,
                                          _OPENMVS_DIRS)
        return self._cache[name]

    def _get(self, name: str, explicit: str | None) -> str:
        if name not in self._cache:
            self._cache[name] = find_tool(name, explicit)
        return self._cache[name]

    # ------------------------------------------------------------- COLMAP versions
    def colmap_help(self, command: str) -> str:
        r = subprocess.run([self.colmap, command, "-h"], capture_output=True, text=True)
        return r.stdout + r.stderr

    def colmap_has_cuda(self) -> bool:
        r = subprocess.run([self.colmap, "-h"], capture_output=True, text=True)
        txt = r.stdout + r.stderr
        return "with CUDA" in txt and "without CUDA" not in txt

    def colmap_option(self, command: str, *candidates: str) -> str | None:
        """Premier nom d'option supporté (les noms changent entre versions de COLMAP)."""
        h = self.colmap_help(command)
        for c in candidates:
            if f"--{c} " in h or f"--{c}\n" in h:
                return c
        return None

    def check(self, need_video: bool) -> list[str]:
        """Liste des outils manquants (messages lisibles)."""
        missing = []
        names = [("colmap", lambda: self.colmap)]
        if need_video:
            names += [("ffmpeg", lambda: self.ffmpeg), ("ffprobe", lambda: self.ffprobe)]
        names += [(t, (lambda t=t: self.openmvs(t))) for t in OPENMVS_TOOLS]
        for n, fn in names:
            try:
                fn()
            except ToolError as e:
                missing.append(str(e))
        return missing


def run(cmd: list[str], log_file: Path | None = None, cwd: Path | None = None) -> None:
    """Exécute une commande en affichant sa sortie et en la copiant dans un journal."""
    cmd = [str(c) for c in cmd]
    log.info("$ %s", " ".join(cmd))
    fh = open(log_file, "a", encoding="utf-8") if log_file else None
    try:
        if fh:
            fh.write("\n$ " + " ".join(cmd) + "\n")
            fh.flush()
        proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, cwd=cwd,
                                text=True, errors="replace", bufsize=1)
        tail: list[str] = []
        assert proc.stdout is not None
        for line in proc.stdout:
            if fh:
                fh.write(line)
            tail.append(line)
            tail = tail[-30:]
            log.debug(line.rstrip())
        rc = proc.wait()
    finally:
        if fh:
            fh.close()
    if rc != 0:
        raise ToolError(f"La commande a échoué (code {rc}) : {cmd[0]}\n" + "".join(tail))
