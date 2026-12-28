#!/usr/bin/env python3
"""Create a 10,000-file directory tree for queue/scan scalability measurements.

Writes `target/scan-10k/` (ignored by git): 10,000 distinct small PNG/JPEG/WebP files spread over
100 subdirectories, plus a handful of non-image files and one deep symlink-free nesting, so the
scanner's dedupe, extension pre-filter, incremental delivery and virtualised rendering can be
measured against a realistic layout. Pixel content varies per file (a 16×16 noise tile with the
index encoded) so digests are unique.

Usage: python scripts/make-scan-corpus.py [--count 10000] [--out target/scan-10k]
"""
from __future__ import annotations

import argparse
import io
import struct
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def png_bytes(idx: int) -> bytes:
    w = h = 16
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        for x in range(w):
            v = (idx * 31 + x * 7 + y * 13) & 0xFF
            raw += bytes((v, (v * 3) & 0xFF, (idx >> 8) & 0xFF))
    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(bytes(raw), 6)) + chunk(b"tEXt", b"index\0" + str(idx).encode()) + chunk(b"IEND", b""))


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--count", type=int, default=10_000)
    ap.add_argument("--out", default=str(ROOT / "target" / "scan-10k"))
    args = ap.parse_args()
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    for i in range(args.count):
        d = out / f"set{i % 100:02d}"
        d.mkdir(exist_ok=True)
        # Mostly PNG; every 10th file pretends to be another format by extension only, so the
        # sniffing path (extension pre-filter → magic bytes) is exercised.
        ext = ".png" if i % 10 else (".jpg" if i % 20 else ".webp")
        (d / f"img_{i:05d}{ext}").write_bytes(png_bytes(i))
    (out / "notes.txt").write_text("not an image\n")
    (out / "README.md").write_text("scan corpus\n")
    deep = out / "deep"
    for k in range(12):
        deep = deep / f"level{k}"
    deep.mkdir(parents=True, exist_ok=True)
    (deep / "leaf.png").write_bytes(png_bytes(999_999))
    total = sum(1 for _ in out.rglob("*") if _.is_file())
    print(f"{total} files under {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
