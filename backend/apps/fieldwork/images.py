"""Field photos as stored: a JPEG of at most FULL_PX on its long side, and a THUMB_PX
thumbnail for lists and games.

A phone photo (4000 px, ~3.4 MB) becomes ~300-500 KB: enough for the tree sheet, fast on a
phone network, and 100k of them fit in ~40 GB. The photo is turned upright (EXIF
orientation) and saved without its metadata, so the phone's GPS position, model and
time never reach a public file.
"""

import io
import uuid

from django.core.files.base import ContentFile
from PIL import Image, ImageOps

FULL_PX = 1600
THUMB_PX = 400
QUALITY = 82


def _jpeg(img, max_px):
    copy = img.copy()
    copy.thumbnail((max_px, max_px), Image.Resampling.LANCZOS)  # never enlarges
    buf = io.BytesIO()
    copy.save(buf, "JPEG", quality=QUALITY, optimize=True, progressive=True)
    return buf.getvalue()


def shrink(file):
    """``(photo, thumbnail)`` as unsaved files, both named after one new uuid."""
    file.seek(0)
    with Image.open(file) as src:
        img = ImageOps.exif_transpose(src)
        if img.mode != "RGB":
            # Transparent PNGs get a white background instead of black.
            rgba = img.convert("RGBA")
            img = Image.new("RGB", rgba.size, "white")
            img.paste(rgba, mask=rgba.getchannel("A"))
    stem = uuid.uuid4().hex
    return (
        ContentFile(_jpeg(img, FULL_PX), name=f"{stem}.jpg"),
        ContentFile(_jpeg(img, THUMB_PX), name=f"{stem}_t.jpg"),
    )
