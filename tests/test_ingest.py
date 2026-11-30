import shutil
import subprocess

import numpy as np
import pytest
from PIL import Image

from videomesh import ingest as ing


def _img(path, size=(64, 48), orientation=None):
    arr = (np.random.default_rng(0).random((size[1], size[0], 3)) * 255).astype(np.uint8)
    im = Image.fromarray(arr)
    kw = {}
    if orientation:
        ex = Image.Exif()
        ex[0x0112] = orientation
        kw["exif"] = ex.tobytes()
    im.save(path, **kw)


def test_classify():
    from pathlib import Path

    assert ing.classify(Path("a.JPG")) == "image"
    assert ing.classify(Path("a.CR2")) == "raw"
    assert ing.classify(Path("a.nef")) == "raw"
    assert ing.classify(Path("a.MXF")) == "video"
    assert ing.classify(Path("a.txt")) is None


def test_photos_orientation_and_png(tmp_path):
    src = tmp_path / "src"
    src.mkdir()
    _img(src / "a.jpg", orientation=6)  # rotation 90° -> 48x64
    _img(src / "b.png")
    _img(src / "c.png")
    (src / "notes.txt").write_text("x")
    res = ing.ingest([src], tmp_path / "out")
    assert res.num_images == 3 and res.num_photos == 3
    outs = sorted((tmp_path / "out").rglob("*.jpg"))
    sizes = {p.stem: Image.open(p).size for p in outs}
    assert sizes["a"] == (48, 64)
    assert Image.open([p for p in outs if p.stem == "a"][0]).getexif().get(0x0112, 1) == 1


@pytest.mark.skipif(not shutil.which("ffmpeg"), reason="ffmpeg absent")
def test_video_extraction(tmp_path):
    vid = tmp_path / "clip.mov"
    subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=duration=4:size=320x240:rate=25",
                    "-pix_fmt", "yuv420p", str(vid)], check=True)
    res = ing.ingest([vid], tmp_path / "out", max_frames=20)
    assert res.num_videos == 1 and res.sequential
    frames = list((tmp_path / "out").rglob("*.jpg"))
    assert 16 <= len(frames) <= 20
    assert all(f.parent.name.startswith("vid_") for f in frames)


def test_too_few_images(tmp_path):
    _img(tmp_path / "a.jpg")
    with pytest.raises(ValueError):
        ing.ingest([tmp_path / "a.jpg"], tmp_path / "out")
