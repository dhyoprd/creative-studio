#!/usr/bin/env python3
"""Makes the simple shapes that ship with the app. They are checked in, so this
runs only to change them: `python make.py`.

All are in metres and glTF's axes, and stand on the ground about where the world
begins. All but the floor and the figure are a metre wide, high and deep, so how
much one is scaled by is how large it is. A project keeps the bytes of a shape
that it has, so one that is changed here is another to it.
"""

import json
import math
import struct
from pathlib import Path

HERE = Path(__file__).parent
TAU = 2 * math.pi


class Shape:
    """Corners with the normals there, and the triangles between them."""

    def __init__(self):
        self.positions, self.normals, self.indices = [], [], []

    def corner(self, position, normal):
        self.positions.append(position)
        self.normals.append(normal)
        return len(self.positions) - 1

    def face(self, corners, normal):
        """A flat one, whose corners go round counter-clockwise from outside."""
        first, *rest = [self.corner(corner, normal) for corner in corners]
        for second, third in zip(rest, rest[1:]):
            self.indices += [first, second, third]

    def round(self, rings, axes, around):
        """What `rings` are when they go round the first of `axes`. Each is how
        far along that it is, how wide, and how much its normals lean along and
        away from it."""
        along, aside, other = axes
        rows = []
        for at, wide, lean, away in rings:
            row = []
            for turn in range(around):
                turn = TAU * turn / around
                out = add(scaled(aside, math.cos(turn)), scaled(other, math.sin(turn)))
                position = add(at, scaled(out, wide))
                row.append(self.corner(position, add(scaled(along, lean), scaled(out, away))))
            rows.append(row)
        for (near, near_wide), (far, far_wide) in zip(
            zip(rows, (ring[1] for ring in rings)),
            zip(rows[1:], (ring[1] for ring in rings[1:])),
        ):
            for turn in range(around):
                after = (turn + 1) % around
                a, b, c, d = near[turn], near[after], far[turn], far[after]
                # A ring of no width is a point, where one of the two is nothing.
                if near_wide > 0:
                    self.indices += [a, b, c]
                if far_wide > 0:
                    self.indices += [c, b, d]


def add(a, b):
    return [x + y for x, y in zip(a, b)]


def scaled(a, by):
    return [x * by for x in a]


def cross(a, b):
    return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]


def unit(a):
    return scaled(a, 1 / math.sqrt(sum(x * x for x in a)))


def about(along):
    """`along` and two others at right angles to it, right-handed."""
    along = unit(along)
    aside = unit(cross([1.0, 0.0, 0.0] if abs(along[1]) > 0.9 else [0.0, 1.0, 0.0], along))
    return along, aside, cross(along, aside)


def half_ball(at, along, radius, pieces, begins):
    """The rings of the half about `at` that is behind it, or before it."""
    for piece in range(pieces + 1):
        lean = math.pi / 2 * (piece / pieces - begins)
        wide = 0.0 if abs(lean) == math.pi / 2 else math.cos(lean)
        yield add(at, scaled(along, radius * math.sin(lean))), radius * wide, math.sin(lean), wide


def floor():
    """Five metres to a side, and as thin as can be: a wall too if it is stood
    up, so it is seen from both sides."""
    shape = Shape()
    shape.face([[-2.5, 0, 2.5], [2.5, 0, 2.5], [2.5, 0, -2.5], [-2.5, 0, -2.5]], [0, 1, 0])
    return shape


def box():
    shape = Shape()
    for axis in range(3):
        for side in (-1, 1):
            normal, a, b = [[float(i == n % 3) for i in range(3)] for n in range(axis, axis + 3)]
            normal, a = scaled(normal, side), scaled(a, side)
            corners = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)]
            middle = add([0, 0.5, 0], scaled(normal, 0.5))
            shape.face([add(middle, add(scaled(a, u), scaled(b, v))) for u, v in corners], normal)
    return shape


def cylinder():
    shape, up = Shape(), about([0.0, 1.0, 0.0])
    bottom, top = [0, 0, 0], [0, 1, 0]
    shape.round([(bottom, 0.0, -1, 0), (bottom, 0.5, -1, 0)], up, 64)
    shape.round([(bottom, 0.5, 0, 1), (top, 0.5, 0, 1)], up, 64)
    shape.round([(top, 0.5, 1, 0), (top, 0.0, 1, 0)], up, 64)
    return shape


def ball():
    shape, up = Shape(), about([0.0, 1.0, 0.0])
    middle = [0, 0.5, 0]
    lower = list(half_ball(middle, up[0], 0.5, 16, 1))
    shape.round(lower + list(half_ball(middle, up[0], 0.5, 16, 0))[1:], up, 64)
    return shape


def figure():
    """1.75 m high and looking to the front, of the same limbs as the person in
    `studio-render/src/set_view/drawing.rs`. Only the head is upright here, so that
    its top is at exactly that height."""
    limbs = [
        # The head, the neck and the body.
        ([0.0, 1.61, 0.0], [0.0, 1.65, 0.0], 0.10),
        ([0.0, 1.42, 0.0], [0.0, 1.55, 0.0], 0.05),
        ([-0.06, 1.28, 0.0], [0.06, 1.28, 0.0], 0.13),
        ([-0.03, 1.05, 0.0], [0.03, 1.05, 0.0], 0.12),
    ]
    for side in (-1, 1):
        limbs += [
            # The leg, the foot, and the arm above and below its elbow.
            ([0.09 * side, 0.90, 0.0], [0.11 * side, 0.10, 0.0], 0.075),
            ([0.11 * side, 0.05, 0.0], [0.12 * side, 0.05, 0.16], 0.05),
            ([0.20 * side, 1.36, 0.0], [0.27 * side, 1.08, 0.0], 0.045),
            ([0.27 * side, 1.08, 0.0], [0.28 * side, 0.82, 0.06], 0.04),
        ]
    shape = Shape()
    for begin, end, radius in limbs:
        axes = about(add(end, scaled(begin, -1)))
        rings = list(half_ball(begin, axes[0], radius, 6, 1))
        shape.round(rings + list(half_ball(end, axes[0], radius, 6, 0)), axes, 24)
    return shape


def glb(name, shape, colour, two_sided):
    # Rounded, so that every machine makes the same bytes.
    def floats(rows):
        return b"".join(struct.pack("<3f", *(round(x, 6) + 0.0 for x in row)) for row in rows)

    def corner(of):
        sides = [struct.unpack("<f", struct.pack("<f", round(of(side), 6)))[0]
                 for side in zip(*shape.positions)]
        return [side + 0.0 for side in sides]

    parts = [
        (floats(shape.positions), 34962),
        (floats(shape.normals), 34962),
        (struct.pack(f"<{len(shape.indices)}H", *shape.indices), 34963),
    ]
    views, data = [], b""
    for part, target in parts:
        view = {"buffer": 0, "byteOffset": len(data), "byteLength": len(part), "target": target}
        views.append(view)
        data += part + b"\0" * (-len(part) % 4)
    count = len(shape.positions)
    material = {
        "name": name,
        "pbrMetallicRoughness": {
            "baseColorFactor": colour + [1.0],
            "metallicFactor": 0.0,
            "roughnessFactor": 0.9,
        },
    }
    if two_sided:
        material["doubleSided"] = True
    text = {
        "asset": {"version": "2.0", "generator": "make.py"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"name": name, "mesh": 0}],
        "meshes": [
            {
                "name": name,
                "primitives": [
                    {"attributes": {"POSITION": 0, "NORMAL": 1}, "indices": 2, "material": 0}
                ],
            }
        ],
        "materials": [material],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": count, "type": "VEC3",
             "min": corner(min), "max": corner(max)},
            {"bufferView": 1, "componentType": 5126, "count": count, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5123, "count": len(shape.indices),
             "type": "SCALAR"},
        ],
        "bufferViews": views,
        "buffers": [{"byteLength": len(data)}],
    }
    text = json.dumps(text, separators=(",", ":")).encode()
    text += b" " * (-len(text) % 4)
    chunks = struct.pack("<I4s", len(text), b"JSON") + text
    chunks += struct.pack("<I4s", len(data), b"BIN\0") + data
    return struct.pack("<4sII", b"glTF", 2, 12 + len(chunks)) + chunks


def main():
    for name, make, colour, two_sided in [
        ("Floor", floor, [0.35, 0.35, 0.35], True),
        ("Box", box, [0.6, 0.6, 0.6], False),
        ("Cylinder", cylinder, [0.6, 0.6, 0.6], False),
        ("Ball", ball, [0.6, 0.6, 0.6], False),
        ("Figure", figure, [0.42, 0.36, 0.30], False),
    ]:
        (HERE / f"{name.lower()}.glb").write_bytes(glb(name, make(), colour, two_sided))


if __name__ == "__main__":
    main()
