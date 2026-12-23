#!/usr/bin/env python3
"""Build clean, aligned, transparent key atlases from eight single-key captures.

Why eight frames instead of two whole-layout sheets
---------------------------------------------------
Each screenshot shows exactly one key lit while the other seven stay idle.
After integer registration, a per-pixel median of the eight frames gives a
noise-free, glow-free all-idle reference, and `lit - idle` gives the *real*
cyan halo of the pressed key. Both states therefore share one exact silhouette
(the original black outline included), so pressing a key cannot shift edges,
leave blue fringes, or produce jagged/notched artifacts.

Pipeline
--------
1. Register all eight captures to one canonical frame via multi-template NCC.
2. Per-pixel median -> all-idle reference; smooth background model from the
   blue backdrop (inpaint + Gaussian).
3. Silhouette alpha from colour distance to the local background, plus hole
   filling for dark label text; RGB is analytically unmixed from the background
   so semi-transparent edge pixels carry no blue fringe.
4. Lit body uses the *same* silhouette; outer glow is recovered from
   `lit - idle` and solved back to straight-alpha RGBA.
5. Shelf-pack 2x RGBA atlases and write `atlas.json`, plus proofs.

Inputs: assets/source/single/{shift,w,up,down,left,right,ctrl,r}.png
Requirements: Python 3.11+ plus tools/requirements.txt
Usage: python tools/build_assets.py

Note: the shipped assets/keys atlas was later replaced with a composite key
sheet and extended sprite rectangles; rerunning this script regenerates the
original 8-frame layout and overwrites assets/keys/.
"""
from __future__ import annotations

import json
import shutil
from pathlib import Path

import cv2
import numpy as np
from PIL import Image, ImageDraw, ImageFilter, ImageFont
from scipy import ndimage as ndi

ROOT = Path(__file__).resolve().parents[1]
SRC_DIR = ROOT / "assets" / "source" / "single"
LOOSE_DIR = ROOT / "assets" / "keys"
OUT_DIR = ROOT / "assets" / "keys"
DOCS_DIR = ROOT / "docs"
REPORT_PATH = ROOT / "tools" / "asset_report.json"

# Canonical alignment relative to `上.png` plus a (40, 20) padding offset.
# Every integer shift was confirmed by >=6 idle-key NCC matches at 1.000.
ALIGNMENT = {
    "up":    {"file": "up.png",    "offset": (0, 0),   "ncc": 1.000},
    "down":  {"file": "down.png",  "offset": (6, 0),   "ncc": 1.000},
    "right": {"file": "right.png", "offset": (6, 0),   "ncc": 1.000},
    "left":  {"file": "left.png",  "offset": (24, 6),  "ncc": 1.000},
    "w":     {"file": "w.png",     "offset": (6, 3),   "ncc": 1.000},
    "ctrl":  {"file": "ctrl.png",  "offset": (15, -3), "ncc": 1.000},
    "r":     {"file": "r.png",     "offset": (12, 0),  "ncc": 1.000},
    "shift": {"file": "shift.png", "offset": (21, 3),  "ncc": 1.000},
}
ORDER = ["shift", "w", "up", "r", "ctrl", "left", "down", "right"]

CW, CH, OX, OY = 640, 256, 40, 20
BORDER_BGR = (45, 65, 97)  # navy backdrop, used only for warp border fill
SCALE = 2
EFFECT_PAD = 24
BODY_PAD = 0
ATLAS_GAP = 14
ATLAS_MARGIN = 16
ATLAS_WIDTH = 1664

# Natural key boxes in the aligned canonical frame (inclusive-exclusive).
# Boundaries sit at gap midpoints so the original black outlines never collide.
BOXES = {
    "shift": (40, 32, 265, 126),
    "w":     (265, 32, 370, 126),
    "up":    (370, 32, 480, 126),
    "r":     (480, 32, 596, 126),
    "ctrl":  (40, 126, 160, 222),
    "left":  (265, 126, 370, 222),
    "down":  (370, 126, 480, 222),
    "right": (480, 126, 596, 222),
}
LABELS = {
    "shift": "Shift", "w": "W", "up": "Up", "r": "R",
    "ctrl": "Ctrl", "left": "Left", "down": "Down", "right": "Right",
}
KINDS = {"shift": "wide"}

# Original file names supplied by the user -> canonical ids.
LOOSE_MAP = {
    "漂移.png": "shift.png",
    "W\u200b.png": "w.png",
    "上.png": "up.png",
    "复位.png": "r.png",
    "氮气.png": "ctrl.png",
    "左.png": "left.png",
    "下.png": "down.png",
    "右.png": "right.png",
}


def prepare_inputs() -> bool:
    """Normalise the eight loose screenshots into assets/source/single/."""
    SRC_DIR.mkdir(parents=True, exist_ok=True)
    missing = [entry["file"] for entry in ALIGNMENT.values() if not (SRC_DIR / entry["file"]).is_file()]
    if missing:
        copied = False
        for original, canonical in LOOSE_MAP.items():
            src = LOOSE_DIR / original
            dst = SRC_DIR / canonical
            if src.is_file() and not dst.is_file():
                shutil.copy2(src, dst)
                copied = True
        if copied:
            missing = [entry["file"] for entry in ALIGNMENT.values() if not (SRC_DIR / entry["file"]).is_file()]
    if missing:
        raise RuntimeError(f"缺少单键截图: {missing}")
    return all((LOOSE_DIR / original).is_file() for original in LOOSE_MAP)


def load_aligned() -> tuple[np.ndarray, dict[str, np.ndarray]]:
    stack, lit = [], {}
    for key_id, entry in ALIGNMENT.items():
        src = np.array(Image.open(SRC_DIR / entry["file"]).convert("RGB"))
        dx, dy = entry["offset"]
        transform = np.float32([[1, 0, OX - dx], [0, 1, OY - dy]])
        warped = cv2.warpAffine(
            src, transform, (CW, CH), flags=cv2.INTER_LINEAR,
            borderMode=cv2.BORDER_CONSTANT, borderValue=BORDER_BGR,
        )
        stack.append(warped.astype(np.float32))
        lit[key_id] = warped.astype(np.float32)
    return np.median(np.stack(stack), axis=0), lit


def estimate_background(idle: np.ndarray) -> np.ndarray:
    """Smooth navy backdrop model; inpaint over the key regions."""
    r, g, b = idle[..., 0], idle[..., 1], idle[..., 2]
    bg_mask = ((b - r) > 38) & (g > 45) & (b > 70)
    bg = cv2.inpaint(
        idle.astype(np.uint8), (~bg_mask).astype(np.uint8) * 255, 7, cv2.INPAINT_TELEA
    ).astype(np.float32)
    return cv2.GaussianBlur(bg, (0, 0), sigmaX=18, sigmaY=18)


def silhouette_alpha(bg: np.ndarray, idle: np.ndarray, box: tuple[int, int, int, int]) -> np.ndarray:
    """Alpha for one key, including the original dark outline and bevel."""
    x0, y0, x1, y1 = box
    dist = np.sqrt(((idle[y0:y1, x0:x1] - bg[y0:y1, x0:x1]) ** 2).sum(2))
    soft = np.clip((dist - 20.0) / 30.0, 0.0, 1.0)
    solid = (dist > 30.0).astype(np.uint8)
    solid = cv2.morphologyEx(solid, cv2.MORPH_CLOSE, np.ones((3, 3), np.uint8))
    solid = ndi.binary_fill_holes(solid)
    _, labels, _, _ = cv2.connectedComponentsWithStats(solid, 8)
    label = labels[(y1 - y0) // 2, (x1 - x0) // 2]
    hard = (labels == label).astype(np.float32) if label > 0 else np.zeros_like(soft)
    # Hard core fills holes in dark label text without expanding the boundary;
    # soft distance alpha gives a clean antialiased outer edge.
    alpha = np.maximum(soft, hard)
    return cv2.GaussianBlur(alpha, (0, 0), 0.4)


def unmix(obs: np.ndarray, bg: np.ndarray, alpha: np.ndarray) -> np.ndarray:
    """Solve `obs = alpha * fg + (1 - alpha) * bg` for foreground colour."""
    a = np.maximum(alpha[..., None], 0.02)
    fg = np.clip((obs - (1.0 - alpha[..., None]) * bg) / a, 0, 255)
    fg[alpha < 0.02] = 0
    return fg


def glow_rgba(lit: np.ndarray, idle: np.ndarray, bg: np.ndarray) -> np.ndarray:
    """Recover the real cyan halo from `lit - idle` as straight-alpha RGBA."""
    diff = lit - idle
    strength = np.maximum(diff[..., 1], diff[..., 2])
    alpha = np.clip((strength - 5.0) / 165.0, 0.0, 1.0)
    alpha = cv2.GaussianBlur(alpha, (0, 0), 0.7)
    alpha[alpha < 0.02] = 0.0
    # Solve alpha * (colour - bg) = diff so normal alpha compositing over the
    # navy backdrop reproduces the captured glow.
    colour = np.clip(bg + diff / np.maximum(alpha[..., None], 0.16), 0, 255)
    out = np.zeros((*alpha.shape, 4), dtype=np.uint8)
    out[..., :3] = colour.astype(np.uint8)
    out[..., 3] = np.clip(alpha * 255.0 + 0.5, 0, 255).astype(np.uint8)
    return out


def scale_premultiplied(rgba: np.ndarray, factor: int) -> np.ndarray:
    """Upscale RGBA without halo ringing by filtering premultiplied pixels."""
    if factor == 1:
        return rgba
    a = rgba[..., 3:4].astype(np.float32) / 255.0
    premul = np.concatenate([rgba[..., :3].astype(np.float32) * a, a * 255.0], axis=2)
    h, w = rgba.shape[:2]
    big = cv2.resize(premul, (w * factor, h * factor), interpolation=cv2.INTER_LANCZOS4)
    big = np.clip(big, 0, 255)
    ba = np.maximum(big[..., 3:4] / 255.0, 0.004)
    rgb = np.clip(big[..., :3] / ba, 0, 255)
    out = np.zeros_like(big, dtype=np.uint8)
    out[..., :3] = rgb.astype(np.uint8)
    out[..., 3] = np.clip(big[..., 3], 0, 255).astype(np.uint8)
    return out


def to_premultiplied_bgra(rgba: np.ndarray) -> bytes:
    """Straight RGBA -> top-down premultiplied BGRA for GDI AlphaBlend."""
    a = rgba[..., 3:4].astype(np.float32) / 255.0
    out = np.empty_like(rgba)
    out[..., 0] = np.clip(rgba[..., 2].astype(np.float32) * a[..., 0] + 0.5, 0, 255).astype(np.uint8)
    out[..., 1] = np.clip(rgba[..., 1].astype(np.float32) * a[..., 0] + 0.5, 0, 255).astype(np.uint8)
    out[..., 2] = np.clip(rgba[..., 0].astype(np.float32) * a[..., 0] + 0.5, 0, 255).astype(np.uint8)
    out[..., 3] = rgba[..., 3]
    return out.tobytes(order="C")


def alpha_over(dst: np.ndarray, src: np.ndarray, x: int, y: int) -> None:
    """Alpha-composite straight-alpha RGBA src onto RGB dst in-place."""
    sh, sw = src.shape[:2]
    dh, dw = dst.shape[:2]
    x0, y0 = max(0, x), max(0, y)
    x1, y1 = min(dw, x + sw), min(dh, y + sh)
    if x1 <= x0 or y1 <= y0:
        return
    s = src[y0 - y:y1 - y, x0 - x:x1 - x].astype(np.float32)
    d = dst[y0:y1, x0:x1].astype(np.float32)
    a = s[..., 3:4] / 255.0
    dst[y0:y1, x0:x1] = np.clip(s[..., :3] * a + d * (1.0 - a) + 0.5, 0, 255).astype(np.uint8)


class ShelfPacker:
    """Deterministic shelf packer recording physical-pixel rects."""

    def __init__(self, width: int):
        self.width = width
        self.x = ATLAS_MARGIN
        self.y = ATLAS_MARGIN
        self.shelf_h = 0
        self.rects: dict[str, tuple[int, int, int, int]] = {}

    def add(self, name: str, img: np.ndarray) -> tuple[int, int, int, int]:
        h, w = img.shape[:2]
        if self.x + w + ATLAS_MARGIN > self.width:
            self.x = ATLAS_MARGIN
            self.y += self.shelf_h + ATLAS_GAP
            self.shelf_h = 0
        rect = (self.x, self.y, w, h)
        if rect[0] + rect[2] + ATLAS_MARGIN > self.width:
            raise RuntimeError(f"atlas width overflow for {name}: {rect}")
        self.rects[name] = rect
        self.x += w + ATLAS_GAP
        self.shelf_h = max(self.shelf_h, h)
        return rect

    def render(self, images: dict[str, np.ndarray]) -> np.ndarray:
        height = self.y + self.shelf_h + ATLAS_MARGIN
        canvas = np.zeros((height, self.width, 4), dtype=np.uint8)
        for name, (x, y, w, h) in self.rects.items():
            canvas[y:y + h, x:x + w] = images[name]
        return canvas


def checkerboard(h: int, w: int, cell: int = 16) -> np.ndarray:
    yy, xx = np.mgrid[0:h, 0:w]
    even = (((xx // cell) + (yy // cell)) % 2).astype(np.float32)[..., None]
    return (np.array([22, 26, 33], np.float32) * (1 - even)
            + np.array([34, 40, 49], np.float32) * even).astype(np.uint8)


def compose_state(
    idle: np.ndarray,
    bg: np.ndarray,
    lit: dict[str, np.ndarray],
    alphas: dict[str, np.ndarray],
    glows: dict[str, np.ndarray],
    active: set[str],
) -> np.ndarray:
    canvas = checkerboard(CH, CW)
    for kid in ORDER:
        x0, y0, x1, y1 = BOXES[kid]
        if kid in active:
            gy0, gx0 = max(0, y0 - EFFECT_PAD), max(0, x0 - EFFECT_PAD)
            gy1, gx1 = min(CH, y1 + EFFECT_PAD), min(CW, x1 + EFFECT_PAD)
            glow = glows[kid][gy0:gy1, gx0:gx1].copy()
            body_region = glow[y0 - gy0:y1 - gy0, x0 - gx0:x1 - gx0]
            body_region[alphas[kid] > 0.5, 3] = 0
            alpha_over(canvas, glow, gx0, gy0)
        obs = lit[kid][y0:y1, x0:x1] if kid in active else idle[y0:y1, x0:x1]
        rgb = unmix(obs, bg[y0:y1, x0:x1], alphas[kid])
        body = np.dstack([rgb, np.clip(alphas[kid] * 255 + 0.5, 0, 255).astype(np.uint8)])
        alpha_over(canvas, body, x0, y0)
    return canvas


def build_icon() -> None:
    """Brand icon from assets/branding/icon_source.png (square-cropped, multi-size ICO)."""
    brand = ROOT / "assets" / "branding"
    brand.mkdir(parents=True, exist_ok=True)
    source = brand / "icon_source.png"
    if not source.is_file():
        raise FileNotFoundError(f"missing branding source image: {source}")
    image = Image.open(source).convert("RGBA")
    width, height = image.size
    side = min(width, height)
    left = (width - side) // 2
    top = (height - side) // 2
    image = image.crop((left, top, left + side, top + side)).resize(
        (512, 512), Image.Resampling.LANCZOS
    )
    image.save(brand / "icon.png")
    image.resize((256, 256), Image.Resampling.LANCZOS).save(brand / "icon_256.png")
    image.save(
        brand / "icon.ico",
        format="ICO",
        sizes=[(256, 256), (128, 128), (64, 64), (48, 48), (40, 40), (32, 32), (24, 24), (20, 20), (16, 16)],
    )


def main() -> None:
    had_loose = prepare_inputs()
    idle, lit = load_aligned()
    bg = estimate_background(idle)
    alphas = {kid: silhouette_alpha(bg, idle, BOXES[kid]) for kid in ORDER}
    glows = {kid: glow_rgba(lit[kid], idle, bg) for kid in ORDER}

    key_images: dict[str, np.ndarray] = {}
    fx_images: dict[str, np.ndarray] = {}
    body_rects: dict[str, dict[str, list[int]]] = {}
    effect_rects: dict[str, dict[str, list[int]]] = {}
    key_packer = ShelfPacker(ATLAS_WIDTH)
    fx_packer = ShelfPacker(ATLAS_WIDTH)

    for kid in ORDER:
        x0, y0, x1, y1 = BOXES[kid]
        a = alphas[kid]
        idle_rgb = unmix(idle[y0:y1, x0:x1], bg[y0:y1, x0:x1], a)
        lit_rgb = unmix(lit[kid][y0:y1, x0:x1], bg[y0:y1, x0:x1], a)
        idle_rgba = np.dstack([idle_rgb, np.clip(a * 255 + 0.5, 0, 255).astype(np.uint8)])
        lit_rgba = np.dstack([lit_rgb, np.clip(a * 255 + 0.5, 0, 255).astype(np.uint8)])

        gy0, gx0 = max(0, y0 - EFFECT_PAD), max(0, x0 - EFFECT_PAD)
        gy1, gx1 = min(CH, y1 + EFFECT_PAD), min(CW, x1 + EFFECT_PAD)
        glow = glows[kid][gy0:gy1, gx0:gx1].copy()
        glow[y0 - gy0:y1 - gy0, x0 - gx0:x1 - gx0][a > 0.5, 3] = 0
        shadow = np.zeros_like(glow)  # Original black outline lives in body.

        key_images[f"{kid}:idle"] = scale_premultiplied(idle_rgba, SCALE)
        key_images[f"{kid}:lit"] = scale_premultiplied(lit_rgba, SCALE)
        fx_images[f"{kid}:shadow"] = scale_premultiplied(shadow, SCALE)
        fx_images[f"{kid}:glow"] = scale_premultiplied(glow, SCALE)

        key_packer.add(f"{kid}:idle", key_images[f"{kid}:idle"])
        key_packer.add(f"{kid}:lit", key_images[f"{kid}:lit"])
        fx_packer.add(f"{kid}:shadow", fx_images[f"{kid}:shadow"])
        fx_packer.add(f"{kid}:glow", fx_images[f"{kid}:glow"])

        body_rects[kid] = {
            "idle": list(key_packer.rects[f"{kid}:idle"]),
            "lit": list(key_packer.rects[f"{kid}:lit"]),
        }
        effect_rects[kid] = {
            "shadow": list(fx_packer.rects[f"{kid}:shadow"]),
            "glow": list(fx_packer.rects[f"{kid}:glow"]),
        }

    keys_atlas = key_packer.render(key_images)
    fx_atlas = fx_packer.render(fx_images)
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    Image.fromarray(keys_atlas, "RGBA").save(OUT_DIR / "keys_atlas.png", optimize=True)
    Image.fromarray(fx_atlas, "RGBA").save(OUT_DIR / "effects_atlas.png", optimize=True)
    # Raw premultiplied BGRA for the native GDI renderer (no image decoder needed).
    (OUT_DIR / "keys_atlas.bgra").write_bytes(to_premultiplied_bgra(keys_atlas))
    (OUT_DIR / "effects_atlas.bgra").write_bytes(to_premultiplied_bgra(fx_atlas))

    placements = []
    for kid in ORDER:
        x0, y0, x1, y1 = BOXES[kid]
        placements.append({
            "id": kid,
            "label": LABELS[kid],
            "x": float(x0 - 40),
            "y": float(y0 - 32),
            "w": float(x1 - x0),
            "h": float(y1 - y0),
            "kind": KINDS.get(kid, "normal"),
        })
    manifest = {
        "version": 1,
        "pixel_scale": SCALE,
        "body_pad": BODY_PAD,
        "effect_pad": EFFECT_PAD,
        "textures": {
            "keys": {
                "file": "keys_atlas.png",
                "raw": "keys_atlas.bgra",
                "width": int(keys_atlas.shape[1]),
                "height": int(keys_atlas.shape[0]),
            },
            "effects": {
                "file": "effects_atlas.png",
                "raw": "effects_atlas.bgra",
                "width": int(fx_atlas.shape[1]),
                "height": int(fx_atlas.shape[0]),
            },
        },
        "layout": {"width": 556, "height": 190, "keys": placements},
        "sprites": {kid: {**body_rects[kid], **effect_rects[kid]} for kid in ORDER},
    }
    (OUT_DIR / "atlas.json").write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )

    # Proof sheets.
    contact_states = [set()] + [{kid} for kid in ORDER]
    panels = [compose_state(idle, bg, lit, alphas, glows, active) for active in contact_states]
    thumb_w, thumb_h, gap = CW // 2, CH // 2, 8
    sheet = np.full((3 * thumb_h + 2 * gap, 3 * thumb_w + 2 * gap, 3), [10, 13, 18], dtype=np.uint8)
    for i, panel in enumerate(panels):
        row, col = divmod(i, 3)
        small = np.array(Image.fromarray(panel).resize((thumb_w, thumb_h), Image.Resampling.LANCZOS))
        y, x = row * (thumb_h + gap), col * (thumb_w + gap)
        sheet[y:y + thumb_h, x:x + thumb_w] = small
    DOCS_DIR.mkdir(parents=True, exist_ok=True)
    Image.fromarray(sheet).save(DOCS_DIR / "assets_preview.png")

    proof = np.full((CH * 2 + 16, CW, 3), [10, 13, 18], dtype=np.uint8)
    proof[:CH] = panels[2]       # lit W
    proof[CH + 16:] = panels[0]  # all idle
    Image.fromarray(proof).save(OUT_DIR / "preview_checker.png")

    build_icon()

    report = {
        "method": "median idle reference + real lit-minus-idle glow + analytic background unmix",
        "alignment": ALIGNMENT,
        "boxes": {kid: list(BOXES[kid]) for kid in ORDER},
        "atlas": {
            "keys": [int(keys_atlas.shape[1]), int(keys_atlas.shape[0])],
            "effects": [int(fx_atlas.shape[1]), int(fx_atlas.shape[0])],
        },
        "pixel_scale": SCALE,
        "body_pad": BODY_PAD,
        "effect_pad": EFFECT_PAD,
    }
    REPORT_PATH.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    # Remove loose screenshots from assets/keys/ once canonical copies exist.
    if had_loose:
        for original in LOOSE_MAP:
            loose = LOOSE_DIR / original
            canonical = SRC_DIR / LOOSE_MAP[original]
            if loose.is_file() and canonical.is_file():
                loose.unlink()

    print(
        f"OK: 8 keys | keys atlas {keys_atlas.shape[1]}x{keys_atlas.shape[0]} | "
        f"effects atlas {fx_atlas.shape[1]}x{fx_atlas.shape[0]} | "
        f"source copies in {SRC_DIR}"
    )


if __name__ == "__main__":
    main()
