#!/usr/bin/env python3
"""Makes the fixtures of the 3D reader's contract suite. They are checked in, so
this runs only to change them: `python make.py`, with Node.js for `npx`.

Everything is built here from nothing but the numbers below. Draco and meshopt
are packed by their makers' own encoders, through glTF Transform, so that what
the app reads wasn't packed by what reads it. So are splats, by PlayCanvas' and
Niantic's.
"""

import base64
import gzip
import json
import math
import os
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

HERE = Path(__file__).parent
GLTF_TRANSFORM = "@gltf-transform/cli@4.5.1"
SPLAT_TRANSFORM = "@playcanvas/splat-transform@3.13.1"
SPZ = "@adobe/spz@0.3.2"


def png(width, height, color):
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    rows = (b"\0" + bytes(color) * width) * height
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(rows, 9))
        + chunk(b"IEND", b"")
    )


def box(low, high):
    """24 corners and 12 triangles, counter-clockwise from outside."""
    positions, normals, uvs, indices = [], [], [], []
    for axis in range(3):
        for side in (0, 1):
            a, b = (axis + 1) % 3, (axis + 2) % 3
            first = len(positions)
            for u, v in ((0, 0), (1, 0), (1, 1), (0, 1)):
                corner = [0.0] * 3
                corner[axis] = (low, high)[side][axis]
                corner[a] = (low, high)[u][a]
                corner[b] = (low, high)[v][b]
                normal = [0.0] * 3
                normal[axis] = (-1.0, 1.0)[side]
                positions.append(corner)
                normals.append(normal)
                uvs.append([float(u), float(v)])
            face = (0, 1, 2, 0, 2, 3) if side else (0, 2, 1, 0, 3, 2)
            indices += [first + corner for corner in face]
    return positions, normals, uvs, indices


class Asset:
    """A glTF under construction, all of whose bytes are in one buffer."""

    def __init__(self):
        self.json = {"asset": {"version": "2.0", "generator": "make.py"}}
        self.bin = b""

    def add(self, name, value):
        self.json.setdefault(name, []).append(value)
        return len(self.json[name]) - 1

    def view(self, data, **more):
        self.bin += b"\0" * (-len(self.bin) % 4)
        view = {"buffer": 0, "byteOffset": len(self.bin), "byteLength": len(data)}
        self.bin += data
        return self.add("bufferViews", view | more)

    def accessor(self, rows, kind, component="f"):
        flat = [x for row in rows for x in row] if kind != "SCALAR" else rows
        kinds = {"f": 5126, "H": 5123, "I": 5125, "B": 5121, "h": 5122}
        accessor = {
            "bufferView": self.view(struct.pack(f"<{len(flat)}{component}", *flat)),
            "componentType": kinds[component],
            "count": len(rows),
            "type": kind,
        }
        if kind == "VEC3":
            accessor["min"] = [min(column) for column in zip(*rows)]
            accessor["max"] = [max(column) for column in zip(*rows)]
        return self.add("accessors", accessor)

    def box(self, low, high, material=None):
        positions, normals, uvs, indices = box(low, high)
        primitive = {
            "attributes": {
                "POSITION": self.accessor(positions, "VEC3"),
                "NORMAL": self.accessor(normals, "VEC3"),
                "TEXCOORD_0": self.accessor(uvs, "VEC2"),
            },
            "indices": self.accessor(indices, "SCALAR", "H"),
        }
        if material is not None:
            primitive["material"] = material
        return primitive

    def scene(self, *nodes):
        self.add("scenes", {"nodes": list(nodes)})
        self.json["scene"] = 0

    def glb(self):
        self.json["buffers"] = [{"byteLength": len(self.bin)}]
        text = json.dumps(self.json, separators=(",", ":")).encode()
        text += b" " * (-len(text) % 4)
        data = self.bin + b"\0" * (-len(self.bin) % 4)
        chunks = struct.pack("<II", len(text), 0x4E4F534A) + text
        chunks += struct.pack("<II", len(data), 0x004E4942) + data
        return struct.pack("<4sII", b"glTF", 2, 12 + len(chunks)) + chunks


def chair():
    """A seat and a back, in two materials, one with a picture. The whole is
    placed twice, the second time half as large and a metre to the right. It is
    0.5 m wide and deep and 1 m high, and stands on the ground."""
    asset = Asset()
    picture = asset.view(png(2, 2, (200, 120, 40)))
    asset.add("images", {"bufferView": picture, "mimeType": "image/png"})
    asset.add("textures", {"source": 0})
    wood = {"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}, "metallicFactor": 0.0}}
    cloth = {"pbrMetallicRoughness": {"baseColorFactor": [0.1, 0.2, 0.8, 1.0]}}
    wood, cloth = (asset.add("materials", material) for material in (wood, cloth))
    seat = asset.box((-0.25, 0.0, -0.25), (0.25, 0.5, 0.25), wood)
    back = asset.box((-0.25, 0.5, -0.25), (0.25, 1.0, -0.15), cloth)
    mesh = asset.add("meshes", {"primitives": [seat, back], "name": "chair"})
    whole = asset.add("nodes", {"mesh": mesh})
    half = asset.add(
        "nodes", {"mesh": mesh, "scale": [0.5, 0.5, 0.5], "translation": [1.0, 0.0, 0.0]}
    )
    asset.scene(whole, half)
    return asset


def character():
    """A box of 2 cm that hangs on one joint, 100 times as large and 1 m up, as
    programs for animation write them. Its own node says something else, which
    doesn't count. It has an animation."""
    asset = Asset()
    primitive = asset.box((-0.01, -0.01, -0.01), (0.01, 0.01, 0.01))
    count = 24
    attributes = primitive["attributes"]
    attributes["JOINTS_0"] = asset.accessor([(0, 0, 0, 0)] * count, "VEC4", "B")
    attributes["WEIGHTS_0"] = asset.accessor([(1.0, 0.0, 0.0, 0.0)] * count, "VEC4")
    mesh = asset.add("meshes", {"primitives": [primitive]})
    unbound = [[1.0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]]
    skin = {"joints": [1], "inverseBindMatrices": asset.accessor(unbound, "MAT4")}
    asset.add("skins", skin)
    asset.add("nodes", {"mesh": mesh, "skin": 0, "translation": [50.0, 0.0, 0.0]})
    asset.add("nodes", {"scale": [100.0] * 3, "translation": [0.0, 1.0, 0.0]})
    times = asset.accessor([0.0, 1.0], "SCALAR")
    asset.json["accessors"][times] |= {"min": [0.0], "max": [1.0]}
    moves = asset.accessor([(0.0, 1.0, 0.0), (0.0, 2.0, 0.0)], "VEC3")
    sampler = {"input": times, "output": moves}
    channel = {"sampler": 0, "target": {"node": 1, "path": "translation"}}
    asset.add("animations", {"samplers": [sampler], "channels": [channel]})
    asset.scene(0, 1)
    return asset


def shapes():
    """A strip and a fan of two triangles each, one triangle without indices or
    normals, a line, which isn't drawn, and an accessor that is sparse."""
    asset = Asset()
    square = [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (1.0, 1.0, 0.0)]
    strip = {"attributes": {"POSITION": asset.accessor(square, "VEC3")}, "mode": 5}
    around = [square[i] for i in (0, 1, 3, 2)]
    fan = {"attributes": {"POSITION": asset.accessor(around, "VEC3")}, "mode": 6}
    line = {"attributes": {"POSITION": asset.accessor(square[:2], "VEC3")}, "mode": 1}
    # All three corners are at the origin but for two that are moved.
    moved = asset.view(struct.pack("<6f", 2.0, 0.0, 0.0, 0.0, 2.0, 0.0))
    places = asset.view(struct.pack("<2H", 1, 2))
    sparse = {
        "count": 2,
        "indices": {"bufferView": places, "componentType": 5123},
        "values": {"bufferView": moved},
    }
    accessor = {"componentType": 5126, "count": 3, "type": "VEC3", "sparse": sparse}
    accessor |= {"min": [0.0, 0.0, 0.0], "max": [2.0, 2.0, 0.0]}
    sparse = {"attributes": {"POSITION": asset.add("accessors", accessor)}}
    mesh = asset.add("meshes", {"primitives": [strip, fan, line, sparse]})
    asset.scene(asset.add("nodes", {"mesh": mesh}))
    return asset


def in_parts(asset, folder):
    """The same as a `.gltf` with its bytes and its picture beside it. What no
    program should touch is in it too."""
    folder.mkdir(exist_ok=True)
    parts = json.loads(json.dumps(asset.json))
    picture = parts["bufferViews"][0]
    data = asset.bin[picture["byteOffset"] :][: picture["byteLength"]]
    (folder / "wood grain.png").write_bytes(data)
    half = parts["bufferViews"][5]["byteOffset"]
    for view in parts["bufferViews"][5:]:
        view["buffer"] = 1
        view["byteOffset"] -= half
    (folder / "parts").mkdir(exist_ok=True)
    (folder / "parts" / "seat.bin").write_bytes(asset.bin[:half])
    (folder / "parts" / "back.bin").write_bytes(asset.bin[half:])
    parts["buffers"] = [
        {"uri": "parts/seat.bin", "byteLength": half},
        {"uri": "./parts/back.bin", "byteLength": len(asset.bin) - half},
    ]
    parts["images"] = [{"uri": "wood%20grain.png"}]
    parts["extras"] = {"note": "kept", "exact": 0.1}
    (folder / "chair.gltf").write_text(json.dumps(parts, indent=1), encoding="utf-8")


def embedded(asset):
    """The same with everything in its JSON."""
    parts = json.loads(json.dumps(asset.json))
    data = base64.b64encode(asset.bin).decode()
    uri = f"data:application/octet-stream;base64,{data}"
    parts["buffers"] = [{"uri": uri, "byteLength": len(asset.bin)}]
    return json.dumps(parts).encode()


def gaussians():
    """Five Gaussians of the third degree, as training writes them: y is down and
    z forwards. Each is unlike the others in all that it has."""
    places = [(0, 0, 0), (1, 0, 0), (0, -2, 0), (0, 0, 3), (-0.5, -0.25, -1.5)]
    axes = [(1, 2, 2), (2, -1, 2), (-2, 2, 1), (0, 0, 3), (3, 0, 0)]
    for nth, (place, axis) in enumerate(zip(places, axes)):
        half = 0.3 + nth * 0.5
        # Not of length 1, as it seldom is.
        turn = [2 * math.sin(half) * x / 3 for x in axis] + [2 * math.cos(half)]
        yield {
            "positions": place,
            "colors": [(nth * 2 + i) % 5 * 0.4 - 0.8 for i in range(3)],
            # Red, green and blue of each harmonic in turn.
            "sh": [((nth * 7 + i * 5) % 11 - 5) / 10 for i in range(45)],
            "alphas": [math.log((nth + 1) / (5.5 - nth))],
            "scales": [math.log(0.01 * (1 + (nth + i) % 4)) for i in range(3)],
            "rotations": turn,
        }


def ply(rows):
    numbers = ["x", "y", "z", "nx", "ny", "nz"]
    numbers += [f"f_dc_{i}" for i in range(3)]
    numbers += [f"f_rest_{i}" for i in range(45)]
    numbers += ["opacity", "scale_0", "scale_1", "scale_2"]
    numbers += [f"rot_{i}" for i in range(4)]
    header = ["ply", "format binary_little_endian 1.0", "comment made by make.py"]
    header += [f"element vertex {len(rows)}"]
    header += [f"property float {name}" for name in numbers]
    data = ("\n".join([*header, "end_header"]) + "\n").encode()
    for row in rows:
        # All that is red comes first, and w does.
        rest = [x for channel in range(3) for x in row["sh"][channel::3]]
        *turn, w = row["rotations"]
        numbers = [*row["positions"], 0, 0, 0, *row["colors"], *rest]
        numbers += [*row["alphas"], *row["scales"], w, *turn]
        data += struct.pack(f"<{len(numbers)}f", *numbers)
    return data


def heavy():
    """A `.spz` of more Gaussians than are drawn smoothly, all alike."""
    count = 1_000_001
    header = struct.pack("<4sIIBBBB", b"NGSP", 2, count, 0, 12, 0, 0)
    return gzip.compress(header + bytes(count * (9 + 1 + 3 + 3 + 3)), 9, mtime=0)


def splats():
    """The same splat in each format, and a few of lower degrees. PlayCanvas'
    `.spz` isn't used: it has the axes of a `.ply` and doesn't say so."""
    rows = list(gaussians())
    source = HERE / "splat.ply"
    source.write_bytes(ply(rows))
    (HERE / "splat-heavy.spz").write_bytes(heavy())
    on_windows = sys.platform == "win32"
    for steps in (
        ["splat.glb"],
        ["--filter-harmonics", "0", "splat-degree-0.ply"],
        ["--filter-harmonics", "2", "splat-degree-2.glb"],
        ["splat.compressed.ply"],
    ):
        npx = ["npx", "--yes", SPLAT_TRANSFORM, "--overwrite", str(source)]
        command = [*npx, *steps[:-1], str(HERE / steps[-1])]
        subprocess.run(command, check=True, shell=on_windows)
    with tempfile.TemporaryDirectory() as folder:
        install = ["npm", "install", "--ignore-scripts", "--prefix", folder, SPZ]
        subprocess.run(install, check=True, shell=on_windows)
        numbers = Path(folder) / "splat.json"
        columns = {name: [x for row in rows for x in row[name]] for name in rows[0]}
        numbers.write_text(json.dumps({"count": len(rows), **columns}))
        modules = os.environ | {"NODE_PATH": str(Path(folder) / "node_modules")}
        script = ["node", str(HERE / "make-spz.cjs"), str(numbers), str(HERE)]
        subprocess.run(script, check=True, env=modules)


def transformed(*steps, source, target):
    for command in steps:
        npx = ["npx", "--yes", GLTF_TRANSFORM, command[0], str(source), str(target)]
        subprocess.run(npx + list(command[1:]), check=True, shell=sys.platform == "win32")
        source = target


def main():
    made = chair()
    (HERE / "chair.glb").write_bytes(made.glb())
    (HERE / "chair-embedded.gltf").write_bytes(embedded(made))
    in_parts(made, HERE / "chair")
    (HERE / "character.glb").write_bytes(character().glb())
    (HERE / "shapes.glb").write_bytes(shapes().glb())
    splats()
    source = HERE / "chair.glb"
    transformed(("draco",), source=source, target=HERE / "chair-draco.glb")
    transformed(
        ("draco", "--method", "sequential"),
        source=source,
        target=HERE / "chair-draco-sequential.glb",
    )
    transformed(
        ("meshopt", "--level", "medium"), source=source, target=HERE / "chair-meshopt.glb"
    )
    transformed(
        ("meshopt", "--level", "high"), source=source, target=HERE / "chair-meshopt-filtered.glb"
    )
    transformed(("quantize",), source=source, target=HERE / "chair-quantized.glb")


if __name__ == "__main__":
    main()
