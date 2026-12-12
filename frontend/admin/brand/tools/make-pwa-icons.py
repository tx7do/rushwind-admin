#!/usr/bin/env python
"""make-pwa-icons.py — vue-vben PWA icons (overlay/vue-vben/public/pwa-icon-{192,512}.png).

Same full badge mark as the sidebar logo (docs/brand/rushwind-icon.svg); the
vben PWA manifest references these two sizes. Geometry lives in make-favicon.py
(single geometry source); this script only renders and asserts corner hygiene.
"""
import importlib.util
from pathlib import Path

_spec = importlib.util.spec_from_file_location(
    "make_favicon", Path(__file__).with_name("make-favicon.py")
)
_mod = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_mod)

SIZES = (192, 512)


def main() -> None:
    here = Path(__file__).resolve().parent
    out_dir = here.parent / "overlay" / "vue-vben" / "public"
    out_dir.mkdir(parents=True, exist_ok=True)

    master = _mod.compose(_mod.FULL)
    for size in SIZES:
        icon = _mod.downsize(master, size)
        _mod.assert_clean_corners(icon, f"pwa-{size}")
        out = out_dir / f"pwa-icon-{size}.png"
        icon.save(out, format="PNG")
        print(f"wrote {out}")


if __name__ == "__main__":
    main()
