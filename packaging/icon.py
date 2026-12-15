#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Draw the Open Surround app icon (no image tools needed) and write PNGs.

Usage: icon.py OUT_DIR [SIZE ...]
Writes OUT_DIR/icon-<size>.png. Default sizes cover macOS .icns, Windows
.ico and Linux hicolor themes. Also writes OUT_DIR/open-surround.ico.
"""
import math
import struct
import sys
import zlib
from pathlib import Path

BG = (0x5B, 0x6B, 0xF5)
FG = (0xFF, 0xFF, 0xFF)


def inside(fx, fy):
    """Shape test in unit coordinates: 0 = transparent, 1 = bg, 2 = fg."""
    # Rounded square background.
    r = 0.22
    dx = max(abs(fx - 0.5) - (0.5 - r), 0.0)
    dy = max(abs(fy - 0.5) - (0.5 - r), 0.0)
    if dx * dx + dy * dy > r * r or not (0 <= fx <= 1 and 0 <= fy <= 1):
        return 0
    # Speaker body + cone.
    if 0.18 <= fx < 0.33 and 0.40 <= fy < 0.60:
        return 2
    if 0.33 <= fx < 0.49 and abs(fy - 0.5) < 0.10 + (fx - 0.33) * 1.25:
        return 2
    # Three sound arcs.
    d = math.hypot(fx - 0.45, fy - 0.5)
    ang = abs(math.atan2(fy - 0.5, fx - 0.45))
    if fx > 0.52 and ang < 0.9:
        for radius in (0.16, 0.26, 0.36):
            if abs(d - radius) < 0.035:
                return 2
    return 1


def render(size, ss=4):
    rows = []
    for y in range(size):
        row = bytearray()
        for x in range(size):
            acc = [0, 0, 0, 0]
            for sy in range(ss):
                for sx in range(ss):
                    k = inside((x + (sx + 0.5) / ss) / size, (y + (sy + 0.5) / ss) / size)
                    if k:
                        c = BG if k == 1 else FG
                        acc[0] += c[0]
                        acc[1] += c[1]
                        acc[2] += c[2]
                        acc[3] += 255
            n = ss * ss
            a = acc[3] // n
            if a:
                cov = acc[3] / 255
                row += bytes((int(acc[0] / cov), int(acc[1] / cov), int(acc[2] / cov), a))
            else:
                row += b"\0\0\0\0"
        rows.append(bytes(row))
    return rows


def png(size, rows):
    raw = b"".join(b"\0" + r for r in rows)

    def chunk(kind, data):
        c = struct.pack(">I", len(data)) + kind + data
        return c + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")


def ico(images):
    """ICO file holding PNG images (supported since Windows Vista)."""
    head = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries, blobs = b"", b""
    for size, data in images:
        s = 0 if size >= 256 else size
        entries += struct.pack("<BBBBHHII", s, s, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
        blobs += data
    return head + entries + blobs


def main():
    out = Path(sys.argv[1])
    sizes = [int(s) for s in sys.argv[2:]] or [16, 24, 32, 48, 64, 128, 256, 512, 1024]
    out.mkdir(parents=True, exist_ok=True)
    pngs = {}
    for s in sizes:
        pngs[s] = png(s, render(s, 4 if s <= 256 else 2))
        (out / f"icon-{s}.png").write_bytes(pngs[s])
    ico_sizes = [s for s in (16, 24, 32, 48, 64, 128, 256) if s in pngs]
    if ico_sizes:
        (out / "open-surround.ico").write_bytes(ico([(s, pngs[s]) for s in ico_sizes]))


if __name__ == "__main__":
    main()
