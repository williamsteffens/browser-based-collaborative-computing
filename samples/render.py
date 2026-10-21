#!/usr/bin/env python3
"""Renders raytracer.wasm across providers: one bytecode job per image tile.

Packs the scene into the C++ structs from raytracer.cpp, submits every tile,
polls until all finish, and stitches the RGB tiles into a PNG. Standard library only.
"""

import argparse
import base64
import colorsys
import json
import math
import struct
import time
import urllib.request
import zlib
from pathlib import Path

SCENE = struct.Struct("<8I3d3dd3d2I")  # struct Scene, 120 bytes
SPHERE = struct.Struct("<3dd3ddd")  # struct Sphere, 72 bytes


def spheres():
    """(center, radius, color, reflectivity, checker_size) tuples."""
    yield (0, -1000, 0), 1000, (0.9, 0.9, 0.9), 0.15, 1.0  # checkered floor
    yield (0, 1, 0), 1, (0.95, 0.95, 0.95), 0.85, 0  # mirror
    yield (-2.3, 0.7, 0.6), 0.7, (0.9, 0.15, 0.1), 0.05, 0
    yield (2.2, 0.8, 0.4), 0.8, (0.15, 0.35, 0.9), 0.3, 0
    for i in range(12):
        angle = 2 * math.pi * i / 12
        color = colorsys.hsv_to_rgb(i / 12, 0.8, 0.95)
        yield (3.6 * math.cos(angle), 0.3, 3.6 * math.sin(angle)), 0.3, color, 0.2, 0


def tile_payload(args, x, y, width, height):
    scene = list(spheres())
    header = SCENE.pack(
        args.width, args.height, x, y, width, height, args.samples, args.bounces,
        0, 2.2, -7,  # camera position
        0, 0.7, 0,  # camera target
        math.tan(math.radians(args.fov) / 2),
        -1.0, 1.6, -0.8,  # toward the light
        len(scene), 0,
    )
    body = b"".join(SPHERE.pack(*c, r, *rgb, refl, checker) for c, r, rgb, refl, checker in scene)
    return header + body


def request(url, body=None):
    data = None if body is None else json.dumps(body).encode()
    headers = {"Content-Type": "application/json"}
    with urllib.request.urlopen(urllib.request.Request(url, data, headers)) as response:
        return json.load(response)


def write_png(path, width, height, rgb):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    stride = width * 3
    rows = b"".join(b"\0" + rgb[y * stride:(y + 1) * stride] for y in range(height))
    Path(path).write_bytes(
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(bytes(rows), 9))
        + chunk(b"IEND", b"")
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--broker", default="http://127.0.0.1:42069")
    parser.add_argument("--module", default=Path(__file__).with_name("raytracer.wasm"), type=Path)
    parser.add_argument("--out", default="raytracer.png")
    parser.add_argument("--width", type=int, default=960)
    parser.add_argument("--height", type=int, default=540)
    parser.add_argument("--tile", type=int, default=120, help="tile edge in pixels")
    parser.add_argument("--samples", type=int, default=3, help="n x n rays per pixel")
    parser.add_argument("--bounces", type=int, default=4)
    parser.add_argument("--fov", type=float, default=45, help="vertical, in degrees")
    args = parser.parse_args()

    module = base64.b64encode(args.module.read_bytes()).decode()
    started = time.monotonic()
    pending = {}
    for y in range(0, args.height, args.tile):
        for x in range(0, args.width, args.tile):
            width, height = min(args.tile, args.width - x), min(args.tile, args.height - y)
            payload = base64.b64encode(tile_payload(args, x, y, width, height)).decode()
            job = request(f"{args.broker}/jobs", {
                "workload": "bytecode",
                "parameters": {"module": module, "payload": payload},
            })
            pending[job["id"]] = (x, y, width, height)
    print(f"submitted {len(pending)} tiles")

    image = bytearray(args.width * args.height * 3)
    while pending:
        time.sleep(0.2)
        for job_id, (x, y, width, height) in list(pending.items()):
            status = request(f"{args.broker}/jobs/{job_id}")
            if not isinstance(status, dict):
                continue  # "Queued" or "Running"
            if "Failed" in status:
                raise SystemExit(f"tile at ({x}, {y}) failed: {status['Failed']['result']}")
            tile = base64.b64decode(status["Completed"]["result"]["output"])
            for row in range(height):
                start = ((y + row) * args.width + x) * 3
                image[start:start + width * 3] = tile[row * width * 3:(row + 1) * width * 3]
            del pending[job_id]
        print(f"\r{len(pending)} tiles remaining ", end="", flush=True)

    write_png(args.out, args.width, args.height, image)
    print(f"\nwrote {args.out} in {time.monotonic() - started:.1f}s")


if __name__ == "__main__":
    main()
