"""Writes a small upstream terrain planet for `scripts/check-terrain.sh`.

    terrain_fixture.py <out.pmtiles> <variant>

A clustered PMTiles v3 archive of real 512 px lossless WebP Terrarium tiles (`terrain-tiles/`):
every tile to zoom 3, and the z8-z11 descendants of the zoom-5 tiles 9/13 and 16/8. Every seventh
tile is open ocean. <variant> picks the land elevations, so two variants are two different
postings; the variants `spike` and `void` put a 9 500 m or a 0x000000 tile into the regions.
"""

import gzip
import struct
import sys
from pathlib import Path

TILES = Path(__file__).resolve().parent / "terrain-tiles"


def tile_id(z, x, y):
    acc = sum(4**i for i in range(z))
    n, d, s = 1 << z, 0, (1 << z) // 2
    while s > 0:
        rx, ry = int(x & s > 0), int(y & s > 0)
        d += s * s * ((3 * rx) ^ ry)
        if ry == 0:
            if rx == 1:
                x, y = n - 1 - x, n - 1 - y
            x, y = y, x
        s //= 2
    return acc + d


def varint(v):
    out = bytearray()
    while True:
        b = v & 0x7F
        v >>= 7
        out.append(b | (0x80 if v else 0))
        if not v:
            return bytes(out)


def main(path, variant):
    ids = {tile_id(z, x, y) for z in range(4) for x in range(1 << z) for y in range(1 << z)}
    for x5, y5 in ((9, 13), (16, 8)):
        for z in range(8, 12):
            span = 1 << (z - 5)
            ids |= {tile_id(z, x, y) for x in range(x5 * span, (x5 + 1) * span) for y in range(y5 * span, (y5 + 1) * span)}
    land = [(TILES / f"l{i}.webp").read_bytes() for i in range(1, 7)]
    shift = sum(variant.encode())
    fault = (TILES / f"{variant}.webp").read_bytes() if variant in ("spike", "void") else None
    deep = [t for t in sorted(ids) if t >= 21845 and t % 7]
    data, offsets, entries = bytearray(), {}, []
    for tid in sorted(ids):
        if fault is not None and tid == deep[len(deep) // 2]:
            body = fault
        elif tid % 7 == 0:
            body = (TILES / "ocean.webp").read_bytes()
        else:
            body = land[(tid + shift) % 6]
        if body not in offsets:
            offsets[body] = len(data)
            data += body
        entries.append((tid, offsets[body], len(body)))
    directory = varint(len(entries))
    last = 0
    for tid, _, _ in entries:
        directory += varint(tid - last)
        last = tid
    directory += b"".join(varint(1) for _ in entries)
    directory += b"".join(varint(length) for _, _, length in entries)
    directory += b"".join(varint(offset + 1) for _, offset, _ in entries)
    root = gzip.compress(bytes(directory), mtime=0)
    metadata = gzip.compress(b'{"attribution":"fixture"}', mtime=0)
    root_off = 127
    meta_off = root_off + len(root)
    data_off = meta_off + len(metadata)
    header = b"PMTiles" + bytes([3])
    header += struct.pack("<QQQQQQQQQQQ", root_off, len(root), meta_off, len(metadata), 0, 0,
                          data_off, len(data), len(ids), len(entries), len(offsets))
    header += bytes([1, 2, 1, 4, 0, 12])
    header += struct.pack("<iiiiBii", -1800000000, -850511290, 1800000000, 850511290, 0, 0, 0)
    assert len(header) == 127
    with open(path, "wb") as out:
        out.write(header + root + metadata + bytes(data))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
