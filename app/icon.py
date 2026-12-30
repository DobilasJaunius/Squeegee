"""Draws app/squeegee.ico: a glass dock in front of a coloured sky. Plain Python: python app/icon.py"""
import struct, zlib
from pathlib import Path

def box(x, y, cx, cy, hw, hh, r):  # distance to a box with round corners, below 0 inside
    dx, dy = abs(x - cx) - hw + r, abs(y - cy) - hh + r
    return (max(dx, 0) ** 2 + max(dy, 0) ** 2) ** 0.5 + min(max(dx, dy), 0) - r

def picture(n):
    rows, px = b"", 256 / n
    cover = lambda d: min(max(0.5 - d / px, 0), 1)
    mix = lambda a, b, t: [p + (q - p) * t for p, q in zip(a, b)]
    small = n < 40  # fewer and larger parts, or they would blur into each other
    for j in range(n):
        row = b"\0"
        for i in range(n):
            x, y = (i + 0.5) * px, (j + 0.5) * px
            out = box(x, y, 128, 128, 120, 120, 56)
            t = (x * 0.35 + y) / 346
            c = mix([64, 150, 255], [126, 74, 236], min(t * 1.25, 1))
            c = mix(c, [255, 150, 190], 0.75 * max(0, 1 - (((x - 205) / 120) ** 2 + ((y - 45) / 110) ** 2) ** 0.5))
            if not small: c = mix(c, [255] * 3, 0.55 * cover(abs(out + 3) - 2.2) * max(0, 1 - y / 200))
            hw, hh, cy = (100, 46, 150) if small else (92, 36, 156)
            d = box(x, y, 128, cy, hw, hh, hh)
            c = mix(c, [255] * 3, cover(d) * (0.34 + 0.10 * (cy - y) / hh))
            c = mix(c, [255] * 3, 0.85 * cover(abs(d + 3) - (2.5 if not small else 0)) * (0.35 + 0.65 * max(0, (cy - y) / hh)))
            for k in (-1, 0, 1):
                c = mix(c, [255] * 3, cover(box(x, y, 128 + k * (54 if small else 50), cy, 17, 17, 7 if not small else 9)))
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
