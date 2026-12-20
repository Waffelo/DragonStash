"""Generate deterministic PNG landscapes for offline testing."""

import argparse
import hashlib
import json
import random
import struct
import zlib
from pathlib import Path


PALETTES = [
    "502866 ff7a60 ffe4a2 b44866 692e54 291d3a",
    "17416a 59c3b2 f5f9c5 328290 1c566c 112636",
    "412781 e493ca fff3d8 9e67bd 534582 291c47",
    "417cba fdc48f fff0cd c78260 674b54 273043",
]


def chunk(name, data):
    return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))


def landscape(index):
    rng = random.Random(index)
    width, height = [(96, 96), (128, 80), (80, 120)][index % 3]
    sky, haze, light, *hills = map(bytes.fromhex, PALETTES[index % 4].split())
    sun_x, sun_y = rng.randrange(20, width - 20), rng.randrange(16, 40)
    stars = {(rng.randrange(width), rng.randrange(30)) for _ in range(25)}
    rows = []
    for y in range(height):
        t = min(1, y / (height * 0.65))
        color = bytes(round(a + t * (b - a)) for a, b in zip(sky, haze))
        rows.append([
            light if (x - sun_x)**2 + (y - sun_y)**2 < 144 or (x, y) in stars else color
            for x in range(width)
        ])

    for layer, color in enumerate(hills):
        base = int(height * (0.50 + layer * 0.15))
        ridge = base
        for x in range(width):
            if x % 14 == 0:
                slope = rng.choice([-1, 1])
            ridge = max(base - 14, min(base + 14, ridge + slope + rng.randint(-1, 1)))
            for y in range(ridge, height):
                rows[y][x] = color

    pixels = b"".join((b"\x00" + b"".join(pixel * 4 for pixel in row)) * 4 for row in rows)
    header = struct.pack(">IIBBBBB", width * 4, height * 4, 8, 2, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b""))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--count", type=int, default=24)
    parser.add_argument("--provider",action="store_true")
    args = parser.parse_args()
    args.destination.mkdir(parents=True, exist_ok=True)
    posts = []
    for i in range(args.count):
        with (args.destination / f"Summit {i:04}.png").open("xb") as file:
            data = landscape(i)
            file.write(data)
        if args.provider:
            posts.append(dict(id=1000+i, rating="s", tags={"artist": ["summit"], "general": ["sky", f"palette_{i%4}"]},
                              original=dict(name=f"Summit {i:04}.png",size=len(data),sha256=hashlib.sha256(data).hexdigest())))
    if args.provider:
        with (args.destination / "favorites.json").open("x") as file:
            json.dump(dict(account="fixture", posts=posts), file)
