#!/usr/bin/env python
"""export-rushwind-logo.py — fan the RushWind mark out to the framework repo
(D:/RustProject/rushwind/assets/logo): SVG variants + favicon.ico + the PNG suite.

rushwind-admin owns the geometry (make-favicon.py is the single source); the
framework repo distributes it. Composition mapping for the PNG suite:
- icon-{512,192}.png          full badge, RGBA with truly transparent rounded
                              corners (the old suite had white-filled corners —
                              exactly the defect assert_clean_corners pins shut)
- favicon-{48,32,16}.png      favicon variant (no streaks, bolder strokes)
- apple-touch-icon.png        full-bleed square (rx=0; iOS rounds by itself)
- icon-512-cropped.png        badgeless gradient mark, tight-cropped, RGBA
"""
import shutil
import sys
from pathlib import Path

import numpy as np

import importlib.util

_spec = importlib.util.spec_from_file_location(
    "make_favicon", Path(__file__).with_name("make-favicon.py")
)
mk = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(mk)

HERE = Path(__file__).resolve()
# parents: [0]=tools [1]=brand [2]=frontend/admin [3]=frontend [4]=rushwind-admin [5]=D:/RustProject
ADMIN_BRAND_MASTER = HERE.parents[4] / "docs" / "brand"  # rushwind-admin/docs/brand
OUT = Path(sys.argv[1]) if len(sys.argv) > 1 else HERE.parents[5] / "rushwind" / "assets" / "logo"

CLIP_D = "M 0 0 H 512 V 325 L 285 325 L 250 265 L 512 265 V 512 H 0 Z"
OUTER_D = (
    "M 130 366 L 168 242 C 192 168 254 148 306 148 C 358 148 384 182 380 222 "
    "C 376 262 338 288 286 300"
)
INNER_D = (
    "M 294 218 C 256 218 232 242 232 272 C 232 316 288 366 368 366 "
    "C 392 366 410 362 422 358"
)
STREAK_D = (
    "M 118 202 C 124 200 130 204 132 210 C 134 216 130 222 124 224 L 62 241 "
    "C 58 242 57 238 61 236 Z",
    "M 100 256 C 107 254 114 258 116 265 C 118 272 114 279 107 281 L 38 300 "
    "C 34 301 33 296 37 294 Z",
)

SVG_HEAD = (
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" width="512" '
    'height="512" role="img" aria-label="RushWind"{extra}>\n'
)


def mark_group(stroke: str, streak_fill: str, clip_ref: str = "") -> str:
    """The mark paths shared by every badgeless SVG variant."""
    return f"""  <g fill="none" stroke="{stroke}" stroke-linecap="round">
    <path d="{OUTER_D}" stroke-width="50"{clip_ref}/>
    <path d="{INNER_D}" stroke-width="48"/>
    <path d="{STREAK_D[0]}" fill="{streak_fill}" stroke="none"/>
    <path d="{STREAK_D[1]}" fill="{streak_fill}" stroke="none"/>
  </g>
"""


def svg_light() -> str:
    return (
        SVG_HEAD.format(extra="")
        + """  <defs>
    <linearGradient id="rw-blue" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="512" y2="512">
      <stop offset="0" stop-color="#1978F3"/>
      <stop offset="1" stop-color="#0450C2"/>
    </linearGradient>
    <!-- Diagonal gap between the outer stem's clipped arc end and the inner spiral arm -->
    <clipPath id="r-outer-clip"><path d="M 0 0 H 512 V 325 L 285 325 L 250 265 L 512 265 V 512 H 0 Z"/></clipPath>
  </defs>

"""
        + mark_group("url(#rw-blue)", "url(#rw-blue)", ' clip-path="url(#r-outer-clip)"')
        + "</svg>\n"
    )


def svg_mono(color: str) -> str:
    return (
        SVG_HEAD.format(extra=f' style="color:{color}"')
        + mark_group("currentColor", "currentColor")
        + "</svg>\n"
    )


def lockup(text_color: str, accent_stops: tuple) -> str:
    """Horizontal lockup: badge mark (scale 0.78) + wordmark, 1180x400."""
    accent = (
        f'<linearGradient id="rw-accent" gradientUnits="userSpaceOnUse" x1="455" y1="310" x2="560" y2="290">\n'
        f'      <stop offset="0" stop-color="{accent_stops[0]}"/>\n'
        f'      <stop offset="1" stop-color="{accent_stops[1]}"/>\n'
        f'    </linearGradient>'
    )
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1180 400" width="1180" height="400" role="img" aria-label="RushWind 锐风">
  <defs>
    <linearGradient id="rw-badge" x1="0%" y1="0%" x2="100%" y2="100%">
      <stop offset="0%" stop-color="#1978F3"/>
      <stop offset="100%" stop-color="#0450C2"/>
    </linearGradient>
    {accent}
    <clipPath id="r-outer-clip"><path d="{CLIP_D}"/></clipPath>
  </defs>

  <g transform="scale(0.78)">
    <rect width="512" height="512" rx="116" fill="url(#rw-badge)"/>
    <g fill="#FFFFFF">
      <path d="{STREAK_D[0]}"/>
      <path d="{STREAK_D[1]}"/>
    </g>
    <path d="{OUTER_D}" fill="none" stroke="#FFFFFF" stroke-width="50" stroke-linecap="round" clip-path="url(#r-outer-clip)"/>
    <path d="{INNER_D}" fill="none" stroke="#FFFFFF" stroke-width="48" stroke-linecap="round"/>
  </g>

  <text x="452" y="238" font-family="'Segoe UI Variable Display','Segoe UI',system-ui,sans-serif" font-size="138" font-weight="800" letter-spacing="-3" fill="{text_color}">RushWind</text>
  <text x="458" y="308" font-family="'Microsoft YaHei','PingFang SC','Noto Sans SC',sans-serif" font-size="34" font-weight="700" letter-spacing="10" fill="url(#rw-accent)">锐风</text>
</svg>
"""


def badgeless_colored_master() -> "np.ndarray":
    """RGBA master of the gradient mark without the badge (for -cropped export)."""
    mask = np.asarray(mk.white_mask(mk.FULL), dtype=np.float32)
    yy, xx = np.mgrid[0: mk.CANVAS, 0: mk.CANVAS].astype(np.float32)
    t = ((xx + yy) / (2.0 * (mk.CANVAS - 1)))[:, :, None]
    rgb = (np.array(mk.BLUE_BRIGHT) * (1 - t) + np.array(mk.BLUE_DEEP) * t).astype(np.float32)
    out = np.concatenate([rgb, mask[:, :, None]], axis=-1)
    return np.clip(out + 0.5, 0, 255).astype(np.uint8)


def tight_crop_512(rgba: "np.ndarray") -> "np.ndarray":
    img = mk.Image.fromarray(rgba, "RGBA")
    x0, y0, x1, y1 = img.getbbox()
    w, h = x1 - x0, y1 - y0
    pad = int(max(w, h) * 0.04)
    side = max(w, h) + 2 * pad
    square = mk.Image.new("RGBA", (side, side), (0, 0, 0, 0))
    crop = img.crop((x0, y0, x1, y1))
    square.paste(crop, ((side - w) // 2, (side - h) // 2), crop)
    return np.asarray(mk.downsize(square, 512))


def main() -> None:
    out = OUT
    (out / "png").mkdir(parents=True, exist_ok=True)

    # Masters + favicon pair: byte-copies from the admin repo (canonical source).
    shutil.copyfile(ADMIN_BRAND_MASTER / "rushwind-icon.svg", out / "rushwind-icon.svg")
    shutil.copyfile(ADMIN_BRAND_MASTER / "rushwind-icon-favicon.svg", out / "favicon.svg")
    favicon_ico = HERE.parents[2] / "brand" / "overlay" / "react" / "public" / "favicon.ico"
    shutil.copyfile(favicon_ico, out / "favicon.ico")
    print(f"copied icon/favicon masters + ico -> {out}")

    (out / "rushwind-icon-light.svg").write_text(svg_light(), encoding="utf-8", newline="\n")
    (out / "rushwind-icon-mono.svg").write_text(svg_mono("#0F172A"), encoding="utf-8", newline="\n")
    (out / "rushwind-icon-mono-inverse.svg").write_text(svg_mono("#F8FAFC"), encoding="utf-8", newline="\n")
    (out / "rushwind-lockup-dark.svg").write_text(lockup("#0F172A", ("#0450C2", "#1978F3")), encoding="utf-8", newline="\n")
    (out / "rushwind-lockup-light.svg").write_text(lockup("#F8FAFC", ("#4D94F5", "#1978F3")), encoding="utf-8", newline="\n")
    print("wrote svg variants (light / mono / mono-inverse / lockup-dark / lockup-light)")

    full = mk.compose(mk.FULL)
    fav = mk.compose(mk.FAVICON)

    png = out / "png"
    for size in (512, 192):
        icon = mk.downsize(full, size)
        mk.assert_clean_corners(icon, f"icon-{size}")
        icon.save(png / f"icon-{size}.png", format="PNG")
    for size in (48, 32, 16):
        f = mk.downsize(fav, size)
        mk.assert_clean_corners(f, f"favicon-{size}")
        f.save(png / f"favicon-{size}.png", format="PNG")

    apple_v = dict(mk.FULL, rx=0)  # full-bleed square; iOS applies its own mask
    apple = mk.downsize(mk.compose(apple_v), 180).convert("RGB")
    apple.save(png / "apple-touch-icon.png", format="PNG")

    cropped = mk.Image.fromarray(tight_crop_512(badgeless_colored_master()), "RGBA")
    cropped.save(png / "icon-512-cropped.png", format="PNG")
    print("wrote png suite (icon-512/192, favicon-48/32/16, apple-touch-180, icon-512-cropped)")


if __name__ == "__main__":
    main()
