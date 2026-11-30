"""Interface en ligne de commande : ``videomesh ENTREES... -o SORTIE``."""

from __future__ import annotations

import argparse
import logging
import sys
from pathlib import Path

from . import __version__
from .pipeline import EXPORT_TYPES, Options, Pipeline
from .tools import ToolError, Tools


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        prog="videomesh",
        description="Reconstruit un mesh 3D texturé à partir de photos (JPEG, PNG, TIFF, RAW...) "
                    "et/ou de vidéos (MP4, MOV, MXF...).",
    )
    p.add_argument("inputs", nargs="*", type=Path, help="fichiers ou dossiers (parcourus récursivement)")
    p.add_argument("-o", "--output", type=Path, default=Path("output"), help="dossier de sortie (défaut : ./output)")
    p.add_argument("--work", type=Path, help="dossier de travail (défaut : SORTIE/work)")
    p.add_argument("--format", dest="export", choices=EXPORT_TYPES, default="obj",
                   help="format du mesh texturé (défaut : obj = OBJ + MTL + textures)")
    p.add_argument("--quality", choices=("draft", "normal", "high"), default="normal",
                   help="précision du nuage dense (draft = rapide, high = pleine résolution)")
    g = p.add_argument_group("vidéo")
    g.add_argument("--fps", type=float, help="images extraites par seconde (défaut : auto selon --max-frames)")
    g.add_argument("--max-frames", type=int, default=300, help="nombre max d'images au total pour les vidéos (défaut : 300)")
    g = p.add_argument_group("avancé")
    g.add_argument("--max-size", type=int, default=3200, help="redimensionne le grand côté des images (0 = garder)")
    g.add_argument("--matcher", choices=("auto", "exhaustive", "sequential"), default="auto")
    g.add_argument("--gpu", choices=("auto", "on", "off"), default="auto", help="GPU pour COLMAP (défaut : si CUDA)")
    g.add_argument("--decimate", type=float, default=1.0, help="facteur de décimation du mesh (0..1], 1 = aucune")
    g.add_argument("--texture-size", type=int, default=8192, help="taille max d'une texture (défaut : 8192)")
    g.add_argument("--threads", type=int, default=-1, help="nombre de threads (défaut : tous)")
    g.add_argument("--resume", action="store_true", help="reprend après la dernière étape terminée")
    g.add_argument("--clean", action="store_true", help="supprime le dossier de travail à la fin")
    g = p.add_argument_group("outils")
    g.add_argument("--colmap", help="chemin de l'exécutable COLMAP (ou variable VIDEOMESH_COLMAP)")
    g.add_argument("--openmvs-dir", help="dossier des exécutables OpenMVS (ou VIDEOMESH_OPENMVS_DIR)")
    g.add_argument("--ffmpeg", help="chemin de ffmpeg")
    g.add_argument("--ffprobe", help="chemin de ffprobe")
    g.add_argument("--check", action="store_true", help="vérifie seulement que les outils sont installés")
    p.add_argument("-v", "--verbose", action="store_true", help="affiche la sortie complète des outils")
    p.add_argument("--version", action="version", version=f"videomesh {__version__}")
    return p


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    logging.basicConfig(level=logging.DEBUG if args.verbose else logging.INFO,
                        format="%(asctime)s %(message)s", datefmt="%H:%M:%S")
    tools = Tools(colmap=args.colmap, openmvs_dir=args.openmvs_dir, ffmpeg=args.ffmpeg, ffprobe=args.ffprobe)

    if args.check:
        missing = tools.check(need_video=True)
        for m in missing:
            print("MANQUANT :", m)
        if not missing:
            print("Tous les outils sont disponibles.")
        return 1 if missing else 0

    if not args.inputs:
        build_parser().error("indiquez au moins une photo, une vidéo ou un dossier")
    if not 0 < args.decimate <= 1:
        build_parser().error("--decimate doit être dans ]0, 1]")

    opts = Options(
        inputs=args.inputs, output=args.output, work=args.work, fps=args.fps, max_frames=args.max_frames,
        max_size=args.max_size, matcher=args.matcher, gpu=args.gpu, quality=args.quality, export=args.export,
        decimate=args.decimate, texture_size=args.texture_size, resume=args.resume, keep_work=not args.clean,
        threads=args.threads,
    )
    try:
        result = Pipeline(opts, tools).run()
    except (ToolError, ValueError, FileNotFoundError) as e:
        logging.error("%s", e)
        return 1
    except KeyboardInterrupt:
        logging.error("Interrompu. Relancez avec --resume pour reprendre.")
        return 130
    print(f"\nMesh texturé : {result}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
