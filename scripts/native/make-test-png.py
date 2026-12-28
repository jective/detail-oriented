#!/usr/bin/env python3
"""Generate a small deterministic RGB(A) PNG for native helper build verification.

No third-party sample images are downloaded: the pattern is synthesised here so the
verification inputs are redistributable and the encoders see real photographic-ish
structure (a smooth gradient, a hard-edged block, and pseudo-random noise) rather
than a flat colour that every encoder handles trivially.

Usage:
    make-test-png.py OUT.png [WIDTH] [HEIGHT] [--rgba] [--depth16]

Only the Python standard library is used (zlib + struct), so it runs on the stock
Python 3.11 present on the build machine and on GitHub runners.
"""

from __future__ import annotations

import struct
import sys
import zlib


def _chunk(tag: bytes, data: bytes) -> bytes:
    return (
        struct.pack(">I", len(data))
        + tag
        + data
        + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
    )


def _sample(x: int, y: int, w: int, h: int) -> tuple[int, int, int, int]:
    # smooth horizontal/vertical gradient
    r = (x * 255) // max(w - 1, 1)
    g = (y * 255) // max(h - 1, 1)
    b = ((x + y) * 255) // max(w + h - 2, 1)
    # hard-edged block in the upper-left quadrant (tests ringing / chroma edges)
    if w // 8 <= x < w // 3 and h // 8 <= y < h // 3:
        r, g, b = 250, 12, 40
    # thin high-frequency lines (tests adaptive quantisation)
    if (y % 7) == 0 and x > w // 2:
        r, g, b = 255 - r, 255 - g, 255 - b
    # deterministic pseudo-noise, no RNG seeding differences across platforms
    n = ((x * 1103515245 + y * 12345) >> 8) & 0x1F
    r = min(255, max(0, r + n - 16))
    g = min(255, max(0, g + ((n * 3) % 31) - 15))
    b = min(255, max(0, b + ((n * 5) % 29) - 14))
    # alpha: opaque except a soft corner wedge (tests hidden-RGB handling)
    a = 255
    if x + y < min(w, h) // 4:
        a = ((x + y) * 255) // max(min(w, h) // 4, 1)
    return r, g, b, a


def make_png(path: str, w: int, h: int, rgba: bool = False, depth16: bool = False) -> None:
    depth = 16 if depth16 else 8
    color_type = 6 if rgba else 2
    channels = 4 if rgba else 3
    raw = bytearray()
    for y in range(h):
        raw.append(0)  # filter type 0 (None)
        for x in range(w):
            px = _sample(x, y, w, h)[:channels]
            if depth16:
                for v in px:
                    raw += struct.pack(">H", (v << 8) | v)
            else:
                raw += bytes(px)
    ihdr = struct.pack(">IIBBBBB", w, h, depth, color_type, 0, 0, 0)
    data = (
        b"\x89PNG\r\n\x1a\n"
        + _chunk(b"IHDR", ihdr)
        + _chunk(b"IDAT", zlib.compress(bytes(raw), 6))
        + _chunk(b"IEND", b"")
    )
    with open(path, "wb") as f:
        f.write(data)


def main(argv: list[str]) -> int:
    args = [a for a in argv[1:] if not a.startswith("--")]
    flags = {a for a in argv[1:] if a.startswith("--")}
    if not args:
        print(__doc__)
        return 2
    out = args[0]
    w = int(args[1]) if len(args) > 1 else 256
    h = int(args[2]) if len(args) > 2 else 192
    make_png(out, w, h, rgba="--rgba" in flags, depth16="--depth16" in flags)
    print(f"wrote {out} {w}x{h} {'RGBA' if '--rgba' in flags else 'RGB'} "
          f"{'16' if '--depth16' in flags else '8'}-bit")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
