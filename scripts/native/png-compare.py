#!/usr/bin/env python3
"""Compare two PNG files pixel-by-pixel at their original precision.

Used by the native helper build scripts to turn "the round trip produced a file" into
"the round trip produced the same pixels" for lossless modes. Standard library only
(zlib + struct), so it runs on the stock Python on the build machine and on CI runners.

Usage:
    png-compare.py A.png B.png [--max-diff N] [--require-identical]

Exit codes:
    0  comparison ran and any --max-diff / --require-identical constraint held
    1  images differ more than allowed, or differ in geometry
    2  usage or decode error

Output is a single line, e.g.
    256x192 RGB8 vs 256x192 RGB8: identical
    256x192 RGB8 vs 256x192 RGB8: max_abs_diff=3 mean_abs_diff=0.412 differing_samples=18744/147456

Supported: non-interlaced PNG, bit depth 8 or 16, colour types 0/2/4/6 (grey, RGB,
grey+alpha, RGBA), filter types 0-4. Palette (type 3) and interlaced PNGs are rejected
rather than silently mishandled.
"""

from __future__ import annotations

import struct
import sys
import zlib

_CHANNELS = {0: 1, 2: 3, 4: 2, 6: 4}
_NAMES = {0: "GREY", 2: "RGB", 4: "GREYA", 6: "RGBA"}


class PngError(Exception):
    pass


def _unfilter(raw: bytes, width: int, height: int, channels: int, depth: int) -> bytearray:
    bpp = channels * (depth // 8)
    stride = width * bpp
    out = bytearray(height * stride)
    pos = 0
    prev = bytearray(stride)
    for y in range(height):
        ft = raw[pos]
        pos += 1
        line = bytearray(raw[pos:pos + stride])
        pos += stride
        if len(line) != stride:
            raise PngError("truncated image data")
        if ft == 0:
            pass
        elif ft == 1:
            for i in range(bpp, stride):
                line[i] = (line[i] + line[i - bpp]) & 0xFF
        elif ft == 2:
            for i in range(stride):
                line[i] = (line[i] + prev[i]) & 0xFF
        elif ft == 3:
            for i in range(stride):
                a = line[i - bpp] if i >= bpp else 0
                line[i] = (line[i] + ((a + prev[i]) >> 1)) & 0xFF
        elif ft == 4:
            for i in range(stride):
                a = line[i - bpp] if i >= bpp else 0
                b = prev[i]
                c = prev[i - bpp] if i >= bpp else 0
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                pred = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                line[i] = (line[i] + pred) & 0xFF
        else:
            raise PngError(f"unsupported filter type {ft}")
        out[y * stride:(y + 1) * stride] = line
        prev = line
    return out


def read_png(path: str):
    with open(path, "rb") as f:
        data = f.read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise PngError(f"{path}: not a PNG")
    pos = 8
    ihdr = None
    idat = bytearray()
    while pos + 8 <= len(data):
        (length,) = struct.unpack(">I", data[pos:pos + 4])
        tag = data[pos + 4:pos + 8]
        body = data[pos + 8:pos + 8 + length]
        pos += 12 + length
        if tag == b"IHDR":
            ihdr = struct.unpack(">IIBBBBB", body)
        elif tag == b"IDAT":
            idat += body
        elif tag == b"IEND":
            break
    if ihdr is None:
        raise PngError(f"{path}: no IHDR")
    width, height, depth, ctype, comp, filt, interlace = ihdr
    if interlace:
        raise PngError(f"{path}: interlaced PNG not supported")
    if ctype not in _CHANNELS:
        raise PngError(f"{path}: colour type {ctype} not supported")
    if depth not in (8, 16):
        raise PngError(f"{path}: bit depth {depth} not supported")
    channels = _CHANNELS[ctype]
    raw = zlib.decompress(bytes(idat))
    planar = _unfilter(raw, width, height, channels, depth)
    if depth == 16:
        samples = list(struct.unpack(f">{len(planar) // 2}H", bytes(planar)))
    else:
        samples = list(planar)
    return {
        "path": path, "w": width, "h": height, "depth": depth,
        "ctype": ctype, "channels": channels, "samples": samples,
        "desc": f"{width}x{height} {_NAMES[ctype]}{depth}",
    }


def main(argv: list[str]) -> int:
    args = [a for a in argv[1:] if not a.startswith("--")]
    flags = [a for a in argv[1:] if a.startswith("--")]
    if len(args) != 2:
        print(__doc__)
        return 2
    max_diff = None
    for f in flags:
        if f.startswith("--max-diff="):
            max_diff = int(f.split("=", 1)[1])
    require_identical = "--require-identical" in flags
    if require_identical:
        max_diff = 0
    try:
        a = read_png(args[0])
        b = read_png(args[1])
    except (PngError, zlib.error, struct.error) as e:
        print(f"decode error: {e}")
        return 2

    head = f"{a['desc']} vs {b['desc']}"
    if (a["w"], a["h"]) != (b["w"], b["h"]):
        print(f"{head}: DIMENSION MISMATCH")
        return 1
    # Compare only the channels both images have (heif-dec drops a fully opaque alpha
    # channel, which is not a pixel difference); report it explicitly.
    n = min(a["channels"], b["channels"])
    note = ""
    if a["channels"] != b["channels"]:
        note = f" (comparing first {n} of {a['channels']}/{b['channels']} channels)"
    scale_a = 257 if a["depth"] == 8 else 1
    scale_b = 257 if b["depth"] == 8 else 1
    total = 0
    diffsum = 0
    diffcount = 0
    maxd = 0
    npx = a["w"] * a["h"]
    sa, sb = a["samples"], b["samples"]
    ca, cb = a["channels"], b["channels"]
    for i in range(npx):
        for c in range(n):
            va = sa[i * ca + c] * scale_a
            vb = sb[i * cb + c] * scale_b
            d = abs(va - vb)
            total += 1
            if d:
                diffcount += 1
                diffsum += d
                if d > maxd:
                    maxd = d
    if maxd == 0:
        print(f"{head}: identical{note}")
        return 0
    mean = diffsum / total if total else 0.0
    # Differences are reported in 16-bit units so 8-bit and 16-bit images are comparable.
    print(f"{head}: max_abs_diff={maxd} mean_abs_diff={mean:.3f} "
          f"differing_samples={diffcount}/{total} (16-bit units){note}")
    if max_diff is not None and maxd > max_diff:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
