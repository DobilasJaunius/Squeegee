"""Draws app/squeegee.ico: a clear glass window with a four-leaf clover in it, in front of a green gradient. Plain Python: python app/icon.py"""
import struct, zlib
from pathlib import Path

def box(x, y, cx, cy, hw, hh, r):  # distance to a box with round corners, below 0 inside
    dx, dy = abs(x - cx) - hw + r, abs(y - cy) - hh + r
    return (max(dx, 0) ** 2 + max(dy, 0) ** 2) ** 0.5 + min(max(dx, dy), 0) - r

def picture(n):
    rows, px = b"", 256 / n
    cover = lambda d: min(max(0.5 - d / px, 0), 1)
    mix = lambda a, b, t: [p + (q - p) * t for p, q in zip(a, b)]
    small = n < 40  # a larger window and clover, wider gaps, or it would all blur into each other
    half, side, gap = (108, 54, max(11, 1.6 * px)) if small else (86, 40, 9)
    def clover(x, y):  # every leaf is a square with a circle on each of its two outer sides; all four are alike
        x, y = abs(x - 128) - gap / 2, abs(y - 128) - gap / 2
        h = side / 2
        return min(box(x, y, h, h, h, h, side * 0.12), box(x, y, side, h, h, h, h), box(x, y, h, side, h, h, h))
    def behind(x, y):
        c = mix([112, 232, 104], [0, 92, 74], min(max((x * 0.45 + y - 20) / 320, 0), 1))
        c = mix(c, [222, 255, 130], 0.8 * max(0, 1 - (((x - 50) / 130) ** 2 + ((y - 36) / 110) ** 2) ** 0.5))
        return mix(c, [0, 190, 160], 0.7 * max(0, 1 - (((x - 225) / 110) ** 2 + ((y - 170) / 120) ** 2) ** 0.5))
    for j in range(n):
        row = b"\0"
        for i in range(n):
            x, y = (i + 0.5) * px, (j + 0.5) * px
            out = box(x, y, 128, 128, 120, 120, 56)
            c = behind(x, y)
            if not small: c = mix(c, [255] * 3, 0.45 * cover(abs(out + 3) - 2.2) * max(0, 1 - y / 200))
            d = box(x, y, 128, 128, half, half, 44)
            c = mix(c, [0, 48, 36], 0.42 * min(max(0.5 - (box(x, y, 128, 136, half, half, 44) - 4) / 26, 0), 1) * (1 - cover(d)))  # its shadow
            bend = max(0, 1 + d / 26) ** 2 * 90  # glass turns what is behind it around near its edge
            reach = max(abs(x - 128), abs(y - 128), 1)
            seen = mix(behind(x - (x - 128) / reach * bend, y - (y - 128) / reach * bend), [255] * 3, 0.24 + 0.12 * (128 - y) / half)
            c = mix(c, seen, cover(d))
            c = mix(c, [255] * 3, cover(abs(d + 2.5) - (2 if not small else 0.35 * px)) * (n > 20) * (0.40 + 0.55 * abs(x + y - 256) / (2 * half)))
            c = mix(c, [0, 70, 50], 0.22 * min(max(0.5 - (clover(x, y - 4) - 3) / 14, 0), 1) * cover(d))
            c = mix(c, [255] * 3, cover(clover(x, y)))
            row += bytes(min(255, max(0, round(v))) for v in c) + bytes([round(255 * cover(out))])
        rows += row
    part = lambda k, d: struct.pack(">I", len(d)) + k + d + struct.pack(">I", zlib.crc32(k + d))
    return b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", n, n, 8, 6, 0, 0, 0)) + part(b"IDAT", zlib.compress(rows, 9)) + part(b"IEND", b"")

sizes = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]
shots, at, head = [picture(n) for n in sizes], 6 + 16 * len(sizes), struct.pack("<HHH", 0, 1, len(sizes))
for n, s in zip(sizes, shots):
    head += struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(s), at); at += len(s)
here = Path(__file__).parent
(here / "squeegee.ico").write_bytes(head + b"".join(shots))
(here / "icon.png").write_bytes(shots[-1])
