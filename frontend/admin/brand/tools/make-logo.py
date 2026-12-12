#!/usr/bin/env python
"""make-logo.py — programmatic sidebar logo (overlay/public/logo.png), 200px.

The logo is the full badge mark (docs/brand/rushwind-icon.svg): brand-blue
rounded badge carrying the white spiral-R and the two wind streaks. The badge
itself is the frame, so there is no bounding-box cropping step; the full 512
viewBox maps straight onto the output square. Downscaling runs premultiplied
and corner transparency is asserted — see make-favicon.py (single geometry
source) for the rationale.
"""
import importlib.util
from pathlib import Path

from PIL import Image

_spec = importlib.util.spec_from_file_location(
    "make_favicon", Path(__file__).with_name("make-favicon.py")
)
_mod = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_mod)

SIZE = 200  # sidebar shows 32px (@2x 64px); 200 leaves headroom
DARK_BG, LIGHT_BG = (11, 15, 25), (255, 255, 255)  # sidebar dark/light backgrounds


def main() -> None:
    here = Path(__file__).resolve().parent

    master = _mod.compose(_mod.FULL)
    logo = _mod.downsize(master, SIZE)
    _mod.assert_clean_corners(logo, "logo-200")

    # Three in-repo frontends each get one copy (byte-identical; rerun to refresh all).
    for fe in ("react", "vue-element", "vue-vben"):
        out = here.parent / "overlay" / fe / "public" / "logo.png"
        out.parent.mkdir(parents=True, exist_ok=True)
        logo.save(out, format="PNG")
        print(f"wrote {out}")

    # Preview: dark top / light bottom, each half = 32px display size (6x nearest) + 200px original
    zoom = _mod.downsize(master, 32).resize((32 * 6, 32 * 6), Image.NEAREST)
    w, half = 32 * 6 + SIZE + 120, 32 * 6 + 120
    preview = Image.new("RGB", (w, half * 2), DARK_BG)
    preview.paste(Image.new("RGB", (w, half), LIGHT_BG), (0, half))
    for top in (0, half):
        preview.paste(zoom, (30, top + (half - zoom.height) // 2), zoom)
        preview.paste(logo, (32 * 6 + 60, top + (half - logo.height) // 2), logo)
    preview_path = here / "logo-preview.png"
    preview.save(preview_path)
    print(f"preview {preview_path}")


if __name__ == "__main__":
    main()
