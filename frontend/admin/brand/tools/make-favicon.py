#!/usr/bin/env python
"""make-favicon.py — programmatic rasterizer for the RushWind Admin mark (favicon.ico).

Geometry source = docs/brand/rushwind-icon.svg (full) / rushwind-icon-favicon.svg
(favicon variant), drawn 1:1 on the 512 viewBox at 4x supersampling. The mark is
the brand-blue rounded badge (#1978F3 -> #0450C2, 45-degree diagonal gradient)
carrying the white spiral-R: an outer stem whose lower-right arc end is clipped
into a clean diagonal gap against the inner spiral tail, plus two wind streaks
(full variant only; the favicon variant drops them and uses bolder strokes).

Corner hygiene (the whole reason this script exists as code rather than a
one-off export): the badge's rounded corners must stay fully transparent
(alpha == 0) at every output size, and transparent pixels must carry RGB 0 so
no dark fringe shows on light backgrounds. Both properties are asserted after
every downscale. Downscaling runs in premultiplied alpha (LANCZOS), which is
what keeps those corners fringe-free; a plain RGBA resize would bleed the
badge color into zero-alpha corners.
"""
from pathlib import Path

import numpy as np
from PIL import Image, ImageChops, ImageDraw

S = 4                    # supersampling factor (512 -> 2048)
CANVAS = 512 * S
BLUE_BRIGHT = (25, 120, 243)   # #1978F3
BLUE_DEEP = (4, 80, 194)       # #0450C2

# Full variant (docs/brand/rushwind-icon.svg)
FULL = {
    "rx": 116,
    "outer_width": 50,
    "inner_width": 48,
    "clip": [(0, 0), (512, 0), (512, 325), (285, 325), (250, 265), (512, 265), (512, 512), (0, 512)],
    "streaks": True,
}
# Favicon variant (docs/brand/rushwind-icon-favicon.svg): rx 124, strokes +4,
# clip notch widened, mark shifted 22px left for optical centering, no streaks.
FAVICON = {
    "rx": 124,
    "outer_width": 54,
    "inner_width": 52,
    "clip": [(0, 0), (512, 0), (512, 325), (265, 325), (230, 265), (512, 265), (512, 512), (0, 512)],
    "streaks": False,
    "x_shift": -22,
}

# Outer stem: slanted rise, big top arc, then the descent into the clipped gap.
OUTER_SEGMENTS = [
    ("line", (130, 366), (168, 242)),
    ("cubic", (168, 242), (192, 168), (254, 148), (306, 148)),
    ("cubic", (306, 148), (358, 148), (384, 182), (380, 222)),
    ("cubic", (380, 222), (376, 262), (338, 288), (286, 300)),
]
# Inner spiral: single turn ending in the lower-right gust tail.
INNER_SEGMENTS = [
    ("cubic", (294, 218), (256, 218), (232, 242), (232, 272)),
    ("cubic", (232, 272), (232, 316), (288, 366), (368, 366)),
    ("cubic", (368, 366), (392, 366), (410, 362), (422, 358)),
]
# Wind streaks as filled outlines: round head (two cubics) -> taper point -> tail return.
STREAKS = [
    [  # upper short streak
        ("cubic", (118, 202), (124, 200), (130, 204), (132, 210)),
        ("cubic", (132, 210), (134, 216), (130, 222), (124, 224)),
        ("line", (124, 224), (62, 241)),
        ("cubic", (62, 241), (58, 242), (57, 238), (61, 236)),
    ],
    [  # lower long streak
        ("cubic", (100, 256), (107, 254), (114, 258), (116, 265)),
        ("cubic", (116, 265), (118, 272), (114, 279), (107, 281)),
        ("line", (107, 281), (38, 300)),
        ("cubic", (38, 300), (34, 301), (33, 296), (37, 294)),
    ],
]


def sample_segments(segments, n=48):
    """Flatten line/cubic segments into one polyline (already scaled by S)."""
    pts = []
    for seg in segments:
        if seg[0] == "line":
            _, p, q = seg
            if not pts:
                pts.append((p[0] * S, p[1] * S))
            pts.append((q[0] * S, q[1] * S))
        else:
            _, p0, p1, p2, p3 = seg
            if not pts:
                pts.append((p0[0] * S, p0[1] * S))
            for t in np.linspace(1.0 / n, 1.0, n):
                x = (
                    (1 - t) ** 3 * p0[0] + 3 * (1 - t) ** 2 * t * p1[0]
                    + 3 * (1 - t) * t**2 * p2[0] + t**3 * p3[0]
                ) * S
                y = (
                    (1 - t) ** 3 * p0[1] + 3 * (1 - t) ** 2 * t * p1[1]
                    + 3 * (1 - t) * t**2 * p2[1] + t**3 * p3[1]
                ) * S
                pts.append((x, y))
    return pts


def stroke_mask(points, width) -> Image.Image:
    """Round-capped stroke along a polyline (L mask).

    Drawn as a union of overlapping filled discs stamped every 8 supersampled
    px: that union is exactly the SVG round-cap stroke, and solid fills cannot
    develop seams. Pillow's own wide-polyline renderer (d.line / joint="curve")
    approximates each segment with rotated rectangles and sheds 1px stray
    specks along curved paths — measured 78 stray pixels on this geometry,
    which survive downscale as white noise dots on the badge.
    """
    img = Image.new("L", (CANVAS, CANVAS), 0)
    d = ImageDraw.Draw(img)
    r = width * S / 2
    stamps = [points[0]]
    for p, q in zip(points, points[1:]):
        seg = ((q[0] - p[0]) ** 2 + (q[1] - p[1]) ** 2) ** 0.5
        k = max(1, int(seg / (2 * S)))
        stamps.extend(
            (p[0] + (q[0] - p[0]) * i / k, p[1] + (q[1] - p[1]) * i / k)
            for i in range(1, k + 1)
        )
    for x, y in stamps:
        d.ellipse([x - r, y - r, x + r, y + r], fill=255)
    return img


def polygon_mask(paths) -> Image.Image:
    """Filled polygons for the wind streaks (L mask)."""
    img = Image.new("L", (CANVAS, CANVAS), 0)
    d = ImageDraw.Draw(img)
    for segments in paths:
        ring = sample_segments(segments)
        # close the ring back to its first point (SVG path "Z")
        ring.append(ring[0])
        d.polygon(ring, fill=255)
    return img


def clip_mask(variant) -> Image.Image:
    img = Image.new("L", (CANVAS, CANVAS), 0)
    d = ImageDraw.Draw(img)
    d.polygon([(x * S, y * S) for x, y in variant["clip"]], fill=255)
    return img


def badge_layer(rx) -> Image.Image:
    """Rounded badge filled with the 45-degree brand gradient (RGBA)."""
    yy, xx = np.mgrid[0:CANVAS, 0:CANVAS].astype(np.float32)
    t = ((xx + yy) / (2.0 * (CANVAS - 1)))[:, :, None]  # axis (0,0) -> (512,512)
    rgb = (np.array(BLUE_BRIGHT) * (1 - t) + np.array(BLUE_DEEP) * t).astype(np.float32)

    mask = Image.new("L", (CANVAS, CANVAS), 0)
    ImageDraw.Draw(mask).rounded_rectangle(
        [0, 0, CANVAS - 1, CANVAS - 1], radius=rx * S, fill=255
    )
    alpha = np.asarray(mask, dtype=np.float32)[:, :, None]
    out = np.concatenate([rgb, alpha], axis=-1)
    return Image.fromarray(np.clip(out + 0.5, 0, 255).astype(np.uint8), "RGBA")


def despeckle(mask: Image.Image) -> Image.Image:
    """Zero out isolated ON pixels (<=2 lit neighbors at ±1/±3 cross offsets).

    Giant PIL ellipse fills can leave a couple of detached edge pixels on
    curved strokes; harmless at 1/4 scale but they are exactly the kind of
    dirt this pipeline refuses to ship.
    """
    b = (np.asarray(mask) > 0).astype(np.int32)
    neigh = np.zeros_like(b)
    for r in (1, 3):
        for axis in (0, 1):
            neigh += np.roll(b, r, axis) + np.roll(b, -r, axis)
    b[(b > 0) & (neigh <= 2)] = 0
    return Image.fromarray((b * 255).astype(np.uint8), "L")


def white_mask(variant) -> Image.Image:
    """Union mask of everything white: clipped outer stem + inner spiral (+ streaks)."""
    shift = variant.get("x_shift", 0)

    def shifted(segments):
        out = []
        for seg in segments:
            if seg[0] == "line":
                _, p, q = seg
                out.append(("line", (p[0] + shift, p[1]), (q[0] + shift, q[1])))
            else:
                _, p0, p1, p2, p3 = seg
                out.append(("cubic", *(np.array(p) + shift for p in (p0, p1, p2, p3))))
        return out

    outer = stroke_mask(sample_segments(shifted(OUTER_SEGMENTS)), variant["outer_width"])
    outer = ImageChops.multiply(outer, clip_mask(variant))  # keep AA along the diagonal cut
    inner = stroke_mask(sample_segments(shifted(INNER_SEGMENTS)), variant["inner_width"])
    mask = ImageChops.add(outer, inner)
    if variant["streaks"]:
        mask = ImageChops.add(mask, polygon_mask(STREAKS))
    return despeckle(mask)


def compose(variant) -> Image.Image:
    """Full mark at supersampled resolution: badge + white strokes."""
    badge = badge_layer(variant["rx"])
    white = np.asarray(white_mask(variant), dtype=np.float32)[:, :, None]
    overlay = Image.fromarray(
        np.concatenate(
            [np.full((CANVAS, CANVAS, 3), 255.0, dtype=np.float32), white], axis=-1
        ).clip(0, 255).astype(np.uint8),
        "RGBA",
    )
    return Image.alpha_composite(badge, overlay)


def downsize(img: Image.Image, size: int) -> Image.Image:
    """LANCZOS downscale in premultiplied alpha (fringe-free edges), then unpremultiply."""
    arr = np.asarray(img, dtype=np.float32)
    a = arr[:, :, 3:4]
    prem = np.concatenate([arr[:, :, :3] * (a / 255.0), a], axis=-1)
    small = Image.fromarray(np.clip(prem + 0.5, 0, 255).astype(np.uint8), "RGBA").resize(
        (size, size), Image.LANCZOS
    )
    out = np.asarray(small, dtype=np.float32)
    ao = out[:, :, 3:4]
    rgb = np.where(ao > 0, out[:, :, :3] * 255.0 / np.maximum(ao, 1.0), 0.0)
    res = np.concatenate([np.clip(rgb, 0, 255), np.clip(ao, 0, 255)], axis=-1)
    return Image.fromarray(res.astype(np.uint8), "RGBA")


def assert_clean_corners(img: Image.Image, name: str) -> None:
    """Badge corners must be fully transparent (alpha 0) — the rounded-rect fringe check."""
    w, h = img.size
    for x, y in ((0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)):
        rgba = img.getpixel((x, y))
        assert rgba[3] == 0, f"{name}: corner ({x},{y}) alpha {rgba[3]} != 0"
        assert rgba[:3] == (0, 0, 0), f"{name}: corner ({x},{y}) carries RGB fringe {rgba[:3]}"
    cx, cy = img.getpixel((w // 2, h // 2)), img.getpixel((w // 2, 2))
    assert cx[3] == 255, f"{name}: center alpha {cx[3]} != 255"
    assert cy[3] > 0, f"{name}: top edge midpoint fully transparent — badge shrunk?"


def main() -> None:
    here = Path(__file__).resolve().parent

    master = compose(FAVICON)
    frames = []
    for size in (48, 32, 16):
        f = downsize(master, size)
        assert_clean_corners(f, f"favicon-{size}")
        frames.append(f)
    f48, f32, f16 = frames

    # Three in-repo frontends each get one copy (byte-identical; rerun to refresh all).
    out = None
    for fe in ("react", "vue-element", "vue-vben"):
        out = here.parent / "overlay" / fe / "public" / "favicon.ico"
        out.parent.mkdir(parents=True, exist_ok=True)
        f48.save(out, format="ICO", append_images=[f32, f16], sizes=[(48, 48), (32, 32), (16, 16)])
        print(f"wrote {out}")

    # Preview: 48/32/16 side by side on dark and light tab-bar backgrounds (6x nearest).
    cell = 48 * 6
    preview = Image.new("RGB", (cell * 3 * 2 + 60, cell), (13, 17, 23))
    light = Image.new("RGB", (cell * 3, cell), (251, 251, 251))
    preview.paste(light, (cell * 3 + 60, 0))
    for i, f in enumerate(frames):
        big = f.resize((cell, cell), Image.NEAREST)
        preview.paste(big, (i * cell, 0), big)
        preview.paste(big, (cell * 3 + 60 + i * cell, 0), big)
    preview_path = here / "favicon-preview.png"
    preview.save(preview_path)
    print(f"preview {preview_path}")

    # Re-read to confirm the frames landed in the file.
    with Image.open(out) as ico:
        print("ico frames:", sorted(ico.info.get("sizes", [])))


if __name__ == "__main__":
    main()
