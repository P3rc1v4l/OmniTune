#!/usr/bin/env python3
"""Writes the neutral placeholder icon assets/OmniTune.ico (no dependencies).

A petrol rounded square with a light ring; to be replaced by the final logo later."""
import struct
import zlib
from pathlib import Path

PETROL = (15, 122, 98)
PAPER = (251, 250, 247)


def pixel(x: float, y: float, n: int):
    r = n * 0.22
    cx = min(max(x, r), n - r)
    cy = min(max(y, r), n - r)
    if (x - cx) ** 2 + (y - cy) ** 2 > r * r:
        return (0, 0, 0, 0)
    d = ((x - n / 2) ** 2 + (y - n / 2) ** 2) ** 0.5
    if n * 0.20 <= d <= n * 0.31:
        return (*PAPER, 255)
    return (*PETROL, 255)


def png(n: int) -> bytes:
    rows = bytearray()
    for y in range(n):
        rows.append(0)
        for x in range(n):
            # 4x4 supersampling for smooth edges.
            total = [0, 0, 0, 0]
            for sy in range(4):
                for sx in range(4):
                    r, g, b, a = pixel(x + (sx + 0.5) / 4, y + (sy + 0.5) / 4, n)
                    total[0] += r * a
                    total[1] += g * a
                    total[2] += b * a
                    total[3] += a
            a = total[3]
            rows += bytes((total[0] // a, total[1] // a, total[2] // a, a // 16) if a else (0, 0, 0, 0))

    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    header = struct.pack(">IIBBBBB", n, n, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(bytes(rows), 9)) + chunk(b"IEND", b"")


def main() -> None:
    sizes = [16, 24, 32, 48, 64, 128, 256]
    images = [png(n) for n in sizes]
    offset = 6 + 16 * len(sizes)
    out = bytearray(struct.pack("<HHH", 0, 1, len(sizes)))
    for n, data in zip(sizes, images):
        out += struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    for data in images:
        out += data
    target = Path(__file__).resolve().parent.parent / "assets" / "OmniTune.ico"
    target.parent.mkdir(exist_ok=True)
    target.write_bytes(out)
    print(f"{target} ({len(out)} bytes)")


if __name__ == "__main__":
    main()
