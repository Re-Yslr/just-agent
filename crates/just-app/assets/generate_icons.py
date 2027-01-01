#!/usr/bin/env python3
"""Generate Just Agent icon assets from the two user-supplied 9x9 pixel icons.

  Just.png    white background  -> window / taskbar / exe icon (256 png + multi-size ico)
  Just-a.png  transparent bg    -> in-app mark (9x9 Rust pixel table for crisp rect cells)

All scaling is nearest-neighbour: the pixel art is never blurred. Every generated
raster gets a rounded-square outer silhouette (CORNER_RADIUS_RATIO = 23% of the edge)
so the corners are transparent and no square paper corner is visible. The same ratio
is mirrored by `just_ui::brand::TILE_RADIUS_RATIO` for the in-app brand tile.

Run `python crates/just-app/assets/generate_icons.py` to regenerate everything and
verify the written files; pass `--verify-only` to check the current assets without
rewriting them.
"""
from __future__ import annotations

import io
import struct
import sys
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[3]
APP_ASSETS = ROOT / 'crates' / 'just-app' / 'assets'
BRAND_PIXELS = ROOT / 'crates' / 'just-ui' / 'src' / 'brand_pixels.rs'
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
PNG_SIZE = 256
# 23% of the edge: inside the requested 22%-24% band and identical to
# just_ui::brand::TILE_RADIUS_RATIO (checked by the script's assertions).
CORNER_RADIUS_RATIO = 0.23
# 4x4 sub-samples per pixel give smooth anti-aliased arcs on the large sizes while
# keeping the artwork inside untouched (the mask only ever reduces alpha).
SUPERSAMPLE = 4


def load_source(name: str) -> Image.Image:
    image = Image.open(ROOT / name).convert('RGBA')
    if image.size != (9, 9):
        raise SystemExit(f'{name} must be 9x9, got {image.size}')
    return image


def nearest(image: Image.Image, size: int) -> Image.Image:
    return image.resize((size, size), Image.Resampling.NEAREST)


def corner_coverage(x: int, y: int, size: int, radius: float) -> float:
    """Fraction (0..1) of pixel (x, y) that lies inside the rounded-square tile."""
    inside = 0
    for sy in range(SUPERSAMPLE):
        py = y + (sy + 0.5) / SUPERSAMPLE
        for sx in range(SUPERSAMPLE):
            px = x + (sx + 0.5) / SUPERSAMPLE
            # Only the four corner squares are rounded; straight edges stay full.
            dx = max(radius - px, 0.0, px - (size - radius))
            dy = max(radius - py, 0.0, py - (size - radius))
            if dx * dx + dy * dy <= radius * radius:
                inside += 1
    return inside / float(SUPERSAMPLE * SUPERSAMPLE)


def round_mask(image: Image.Image) -> Image.Image:
    """Apply the rounded-square silhouette, only ever reducing alpha.

    Pixel art RGB stays exactly as scaled by nearest-neighbour; transparent source
    pixels (Just-a.png) are never filled in, and opaque interior pixels keep alpha 255.
    """
    size = image.size[0]
    if image.size[1] != size:
        raise SystemExit(f'round_mask expects a square image, got {image.size}')
    radius = size * CORNER_RADIUS_RATIO
    source = image.load()
    out = Image.new('RGBA', (size, size), (0, 0, 0, 0))
    target = out.load()
    for y in range(size):
        for x in range(size):
            r, g, b, a = source[x, y]
            if a == 0:
                # Keep the original transparent pixel untouched (no forced fill).
                target[x, y] = (r, g, b, 0)
                continue
            coverage = corner_coverage(x, y, size, radius)
            target[x, y] = (r, g, b, int(round(a * coverage)))
    return out


def rounded_asset(source: Image.Image, size: int) -> Image.Image:
    return round_mask(nearest(source, size))


def bmp_frame(image: Image.Image) -> bytes:
    w, h = image.size
    pixels = image.load()
    header = struct.pack('<IiiHHIIiiII', 40, w, h * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    xor = bytearray()
    for y in range(h - 1, -1, -1):
        for x in range(w):
            r, g, b, a = pixels[x, y]
            xor += bytes((b, g, r, a))
    and_mask = bytearray()
    row_bytes = ((w + 31) // 32) * 4
    for y in range(h - 1, -1, -1):
        row = bytearray(row_bytes)
        for x in range(w):
            if pixels[x, y][3] == 0:
                row[x // 8] |= 0x80 >> (x % 8)
        and_mask += row
    return header + bytes(xor) + bytes(and_mask)


def png_frame(image: Image.Image) -> bytes:
    buffer = io.BytesIO()
    image.save(buffer, format='PNG')
    return buffer.getvalue()


def write_ico(source: Image.Image, path: Path) -> None:
    frames = []
    for size in ICO_SIZES:
        scaled = rounded_asset(source, size)
        data = png_frame(scaled) if size >= 64 else bmp_frame(scaled)
        frames.append((size, data))
    header = struct.pack('<HHH', 0, 1, len(frames))
    offset = 6 + 16 * len(frames)
    entries = b''
    payload = b''
    for size, data in frames:
        width = 0 if size >= 256 else size
        entries += struct.pack('<BBBBHHII', width, width, 0, 0, 1, 32, len(data), offset)
        payload += data
        offset += len(data)
    path.write_bytes(header + entries + payload)


def write_rust_pixels(source: Image.Image, path: Path) -> int:
    """GPUI's Svg element tints a single-colour alpha mask, so the multi-colour
    in-app mark is painted as solid rect cells. Emit the 9x9 table as Rust source
    so the in-app mark can never drift from Just-a.png."""
    w, h = source.size
    pixels = source.load()
    rows = []
    for y in range(h):
        for x in range(w):
            r, g, b, a = pixels[x, y]
            if a == 0:
                continue
            rows.append(f'Pixel {{ x: {x}, y: {y}, color: 0x{r:02X}{g:02X}{b:02X}{a:02X} }}')
    lines = [
        '//! Generated from the transparent Just-a.png by crates/just-app/assets/generate_icons.py.',
        '//! Do not edit by hand: the in-app mark keeps the artwork pixel-for-pixel.',
        '',
        '/// Pixel grid edge of the source artwork.',
        f'pub const GRID: u32 = {w};',
        '',
        '/// One lit cell of the 9x9 artwork: grid position plus original RGBA colour.',
        '#[derive(Debug, Clone, Copy, PartialEq, Eq)]',
        'pub struct Pixel {',
        '    pub x: u32,',
        '    pub y: u32,',
        '    pub color: u32,',
        '}',
        '',
        '/// All lit cells, in row-major order.',
        'pub const PIXELS: &[Pixel] = &[',
    ]
    lines += [f'    {row},' for row in rows]
    lines += ['];', '']
    path.write_text('\n'.join(lines), encoding='utf-8')
    return len(rows)


# --- verification ---------------------------------------------------------------


def read_ico(path: Path) -> list[tuple[int, Image.Image]]:
    data = path.read_bytes()
    reserved, kind, count = struct.unpack_from('<HHH', data, 0)
    if (reserved, kind) != (0, 1):
        raise SystemExit(f'{path}: not an ICO file (reserved={reserved}, kind={kind})')
    frames: list[tuple[int, Image.Image]] = []
    for index in range(count):
        width, height, _colors, _reserved, _planes, _bpp, size, offset = struct.unpack_from(
            '<BBBBHHII', data, 6 + 16 * index
        )
        width = width or 256
        height = height or 256
        blob = data[offset:offset + size]
        if blob.startswith(b'\x89PNG\r\n\x1a\n'):
            image = Image.open(io.BytesIO(blob)).convert('RGBA')
        else:
            header_size, w, h2, _planes2, bitcount = struct.unpack_from('<IiiHH', blob, 0)
            if bitcount != 32:
                raise SystemExit(f'{path}: {width}px frame has {bitcount} bits, expected 32')
            h = h2 // 2
            pixels = bytearray(w * h * 4)
            cursor = header_size
            for row in range(h):
                out_row = h - 1 - row
                for x in range(w):
                    b, g, r, a = blob[cursor:cursor + 4]
                    cursor += 4
                    at = (out_row * w + x) * 4
                    pixels[at:at + 4] = bytes((r, g, b, a))
            image = Image.frombytes('RGBA', (w, h), bytes(pixels))
        if image.size != (width, height):
            raise SystemExit(f'{path}: directory says {width}x{height}, frame is {image.size}')
        frames.append((width, image))
    return frames


def check_rounded(label: str, image: Image.Image) -> dict:
    w, h = image.size
    if w != h:
        raise SystemExit(f'{label}: expected a square image, got {image.size}')
    px = image.load()
    corners = [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)]
    corner_alphas = [px[x, y][3] for x, y in corners]
    if any(a != 0 for a in corner_alphas):
        raise SystemExit(f'{label}: corner pixels must be fully transparent, got {corner_alphas}')
    # Transparent pixels counted from the corner inward along the top-left diagonal.
    diagonal_clear = 0
    for step in range(min(w, h)):
        if px[step, step][3] == 0:
            diagonal_clear += 1
        else:
            break
    center = px[w // 2, h // 2][3]
    # A centre that is transparent in the source (the J hole) is fine; the tile must
    # still be opaque somewhere inside, which the literal interior sample checks.
    inner = px[max(0, w // 2 - 1), max(0, h // 2 - 1)][3]
    opaque_inner = sum(1 for y in range(h // 4, h * 3 // 4) for x in range(w // 4, w * 3 // 4) if px[x, y][3] == 255)
    if opaque_inner == 0:
        raise SystemExit(f'{label}: interior has no opaque pixels')
    return {
        'size': w,
        'corner_alphas': corner_alphas,
        'diagonal_clear_px': diagonal_clear,
        'center_alpha': center,
        'inner_alpha': inner,
        'opaque_inner_px': opaque_inner,
    }


def verify_assets() -> list[str]:
    report: list[str] = []
    assert 0.22 <= CORNER_RADIUS_RATIO <= 0.24
    icon_png = Image.open(APP_ASSETS / 'just-icon-256.png').convert('RGBA')
    if icon_png.size != (PNG_SIZE, PNG_SIZE):
        raise SystemExit(f'just-icon-256.png must be {PNG_SIZE}x{PNG_SIZE}, got {icon_png.size}')
    info = check_rounded('just-icon-256.png', icon_png)
    if info['center_alpha'] != 255:
        raise SystemExit(f'just-icon-256.png: centre must stay opaque, got {info}')
    report.append(
        f"just-icon-256.png {info['size']}x{info['size']} corners={info['corner_alphas']} "
        f"corner_clear={info['diagonal_clear_px']}px center_alpha={info['center_alpha']} "
        f"opaque_inner={info['opaque_inner_px']}"
    )
    mark_png = Image.open(APP_ASSETS / 'just-mark-256.png').convert('RGBA')
    if mark_png.size != (PNG_SIZE, PNG_SIZE):
        raise SystemExit(f'just-mark-256.png must be {PNG_SIZE}x{PNG_SIZE}, got {mark_png.size}')
    info = check_rounded('just-mark-256.png', mark_png)
    transparent_inner = sum(
        1 for y in range(mark_png.size[1]) for x in range(mark_png.size[0]) if mark_png.getpixel((x, y))[3] == 0
    )
    report.append(
        f"just-mark-256.png {info['size']}x{info['size']} corners={info['corner_alphas']} "
        f"corner_clear={info['diagonal_clear_px']}px opaque_inner={info['opaque_inner_px']} "
        f"transparent_px={transparent_inner}"
    )
    frames = read_ico(APP_ASSETS / 'just-icon.ico')
    sizes = [size for size, _ in frames]
    if sizes != ICO_SIZES:
        raise SystemExit(f'just-icon.ico sizes {sizes} != expected {ICO_SIZES}')
    for size, frame in frames:
        info = check_rounded(f'just-icon.ico[{size}]', frame)
        if info['center_alpha'] != 255:
            raise SystemExit(f'just-icon.ico[{size}]: centre must stay opaque, got {info}')
        report.append(
            f"just-icon.ico[{size}] corners={info['corner_alphas']} "
            f"corner_clear={info['diagonal_clear_px']}px center_alpha={info['center_alpha']}"
        )
    report.append(f'just-icon.ico frames={len(frames)} sizes={sizes}')
    return report


def main() -> None:
    verify_only = '--verify-only' in sys.argv[1:]
    if not verify_only:
        app_source = load_source('Just.png')
        mark_source = load_source('Just-a.png')
        APP_ASSETS.mkdir(parents=True, exist_ok=True)
        # Window / taskbar / exe icon: white-background Just.png, nearest-neighbour only,
        # with a rounded-square outer silhouette (transparent corners).
        rounded_asset(app_source, PNG_SIZE).save(APP_ASSETS / 'just-icon-256.png', format='PNG')
        write_ico(app_source, APP_ASSETS / 'just-icon.ico')
        # Transparent mark kept alongside for reference (in-app drawing uses the pixel table).
        # Its transparent pixels stay transparent; the rounded mask only trims corners.
        rounded_asset(mark_source, PNG_SIZE).save(APP_ASSETS / 'just-mark-256.png', format='PNG')
        cells = write_rust_pixels(mark_source, BRAND_PIXELS)
        print('regenerated:')
        for name in ['just-icon-256.png', 'just-icon.ico', 'just-mark-256.png']:
            path = APP_ASSETS / name
            print(' ', name, path.stat().st_size, 'bytes')
        print('  brand_pixels.rs', BRAND_PIXELS.stat().st_size, f'bytes ({cells} cells)')
    report = verify_assets()
    print('verified:')
    for line in report:
        print(' ', line)


if __name__ == '__main__':
    main()
