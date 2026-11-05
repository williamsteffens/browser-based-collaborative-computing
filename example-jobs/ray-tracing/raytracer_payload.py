#!/usr/bin/env python3
"""Writes a raytracer.wasm payload to a binary file, for submitting with curl.

The payload is one Scene struct followed by the Sphere structs from
raytracer.cpp, little-endian with no padding. Edit the settings below.
"""

import colorsys
import math
import struct
from pathlib import Path

OUT = Path("scene.bin")

# Full image size in pixels.
WIDTH = 640
HEIGHT = 480

# The rectangle of the image this job renders. The defaults cover the whole image.
TILE_X = 0
TILE_Y = 0
TILE_WIDTH = WIDTH
TILE_HEIGHT = HEIGHT

SAMPLES = 3  # n x n rays per pixel
BOUNCES = 4  # reflection depth
FOV = 20  # vertical field of view, in degrees

# y is up; looking along +z, +x is to the right.
CAMERA_POSITION = (0, 2.2, -7)
CAMERA_TARGET = (0, 0.7, 0)
LIGHT_DIRECTION = (-1.0, 1.6, -0.8)  # toward the light

# (center, radius, color, reflectivity, checker_size)
# color is linear RGB in [0, 1]; reflectivity 0 is matte, 1 a mirror;
# checker_size > 0 darkens alternate squares in the xz plane.
SPHERES = [
    ((0, -1000, 0), 1000, (0.9, 0.9, 0.9), 0.15, 1.0),  # checkered floor
    ((0, 1, 0), 1, (0.95, 0.95, 0.95), 0.85, 0),  # mirror
    ((-2.3, 0.7, 0.6), 0.7, (0.9, 0.15, 0.1), 0.05, 0),  # red
    ((2.2, 0.8, 0.4), 0.8, (0.15, 0.35, 0.9), 0.3, 0),  # blue
]
# A ring of 12 small spheres in rainbow colors.
for i in range(12):
    angle = 2 * math.pi * i / 12
    SPHERES.append((
        (3.6 * math.cos(angle), 0.3, 3.6 * math.sin(angle)),
        0.3,
        colorsys.hsv_to_rgb(i / 12, 0.8, 0.95),
        0.2,
        0,
    ))

SCENE = struct.Struct("<8I3d3dd3d2I")  # struct Scene, 120 bytes
SPHERE = struct.Struct("<3dd3ddd")  # struct Sphere, 72 bytes
MAX_OUTPUT_BYTES = 1024 * 1024  # providers' limit on a job's output


def main():
    if not (0 <= TILE_X < WIDTH and 0 < TILE_WIDTH <= WIDTH - TILE_X
            and 0 <= TILE_Y < HEIGHT and 0 < TILE_HEIGHT <= HEIGHT - TILE_Y):
        raise SystemExit("the tile must lie inside the image")
    output_bytes = TILE_WIDTH * TILE_HEIGHT * 3
    if output_bytes > MAX_OUTPUT_BYTES:
        raise SystemExit(f"a {TILE_WIDTH}x{TILE_HEIGHT} tile returns {output_bytes} bytes, "
                         f"over the {MAX_OUTPUT_BYTES}-byte limit; use a smaller tile or image")

    header = SCENE.pack(
        WIDTH, HEIGHT,
        TILE_X, TILE_Y, TILE_WIDTH, TILE_HEIGHT,
        SAMPLES, BOUNCES,
        *CAMERA_POSITION,
        *CAMERA_TARGET,
        math.tan(math.radians(FOV) / 2),  # fov_scale
        *LIGHT_DIRECTION,
        len(SPHERES), 0,  # sphere_count, reserved
    )
    spheres = b"".join(
        SPHERE.pack(*center, radius, *color, reflectivity, checker_size)
        for center, radius, color, reflectivity, checker_size in SPHERES
    )
    payload = header + spheres
    OUT.write_bytes(payload)
    print(f"wrote {OUT}: {len(payload)} bytes for the {TILE_WIDTH}x{TILE_HEIGHT} tile at "
          f"({TILE_X}, {TILE_Y}) of a {WIDTH}x{HEIGHT} image")
    print(f"the job returns {output_bytes} bytes of RGB, {TILE_WIDTH * 3} per row")


if __name__ == "__main__":
    main()
