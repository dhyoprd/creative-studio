"""Works out the golden table for the virtual camera, tests/fixtures/camera.json.

It follows spec #186, "The camera and its path", and shares nothing with the
evaluator in src/camera.rs: rotations go through 3x3 matrices, the position
through Bezier control points, and the lens through logarithms. It needs only
Python's standard library:

    python crates/studio-core/reference/camera.py

Numbers are whole millionths of their unit, as on the wire.
"""

import json
import math
from fractions import Fraction
from pathlib import Path

TABLE = Path(__file__).parents[1] / "tests" / "fixtures" / "camera.json"


def micro(value):
    return int(math.floor(value * 1e6 + 0.5))


# Rotations, as 3x3 matrices of rows.


def about(axis, degrees):
    """The rotation by the right hand about an axis of the world."""
    x, y, z = axis
    size = math.sqrt(x * x + y * y + z * z)
    x, y, z = x / size, y / size, z / size
    c, s = math.cos(math.radians(degrees)), math.sin(math.radians(degrees))
    d = 1 - c
    return [
        [c + x * x * d, x * y * d - z * s, x * z * d + y * s],
        [y * x * d + z * s, c + y * y * d, y * z * d - x * s],
        [z * x * d - y * s, z * y * d + x * s, c + z * z * d],
    ]


def times(a, b):
    return [[sum(a[i][k] * b[k][j] for k in range(3)) for j in range(3)] for i in range(3)]


def back(a):
    return [[a[j][i] for j in range(3)] for i in range(3)]


def matrix(q):
    x, y, z, w = (n / 1e6 for n in q)
    n = x * x + y * y + z * z + w * w
    s = 2 / n
    return [
        [1 - s * (y * y + z * z), s * (x * y - z * w), s * (x * z + y * w)],
        [s * (x * y + z * w), 1 - s * (x * x + z * z), s * (y * z - x * w)],
        [s * (x * z - y * w), s * (y * z + x * w), 1 - s * (x * x + y * y)],
    ]


def quaternion(m):
    """x, y, z, w of a rotation, the last that isn't 0 positive."""
    squares = [
        1 + m[0][0] - m[1][1] - m[2][2],
        1 - m[0][0] + m[1][1] - m[2][2],
        1 - m[0][0] - m[1][1] + m[2][2],
        1 + m[0][0] + m[1][1] + m[2][2],
    ]
    largest = squares.index(max(squares))
    size = math.sqrt(squares[largest]) / 2
    f = 1 / (4 * size)
    x, y, z, w = {
        0: (size, (m[0][1] + m[1][0]) * f, (m[0][2] + m[2][0]) * f, (m[2][1] - m[1][2]) * f),
        1: ((m[0][1] + m[1][0]) * f, size, (m[1][2] + m[2][1]) * f, (m[0][2] - m[2][0]) * f),
        2: ((m[0][2] + m[2][0]) * f, (m[1][2] + m[2][1]) * f, size, (m[1][0] - m[0][1]) * f),
        3: ((m[2][1] - m[1][2]) * f, (m[0][2] - m[2][0]) * f, (m[1][0] - m[0][1]) * f, size),
    }[largest]
    q = [micro(n) for n in (x, y, z, w)]
    last = next(n for n in reversed(q) if n)
    return [-n for n in q] if last < 0 else q


def part_of(m, share):
    """`share` of the turn `m`, which is of less than half a circle."""
    axis = (m[2][1] - m[1][2], m[0][2] - m[2][0], m[1][0] - m[0][1])
    sine = math.sqrt(sum(a * a for a in axis)) / 2
    cosine = (m[0][0] + m[1][1] + m[2][2] - 1) / 2
    if sine < 1e-12:
        return about((0, 1, 0), 0)
    return about(axis, share * math.degrees(math.atan2(sine, cosine)))


# Positions.


def minus(a, b):
    return [x - y for x, y in zip(a, b)]


def size(a):
    return math.sqrt(sum(x * x for x in a))


def velocity(keys, i):
    """From key i to the next, or None if there is none or they are equal."""
    if i < 0 or i + 1 >= len(keys):
        return None
    a, b = keys[i], keys[i + 1]
    if a["position"] == b["position"]:
        return None
    span = float(b["time"] - a["time"])
    return [(y - x) / 1e6 / span for x, y in zip(a["position"], b["position"])]


def tangent(before, after):
    """The harmonic mean speed of the two, along the mean of their directions."""
    s, t = size(before), size(after)
    mean = 2 / (1 / s + 1 / t)
    return [mean * (x / s + y / t) / 2 for x, y in zip(before, after)]


def position(keys, i, share):
    v = velocity(keys, i)
    a = [x / 1e6 for x in keys[i]["position"]]
    d = [x / 1e6 for x in keys[i + 1]["position"]]
    if v is None:
        return a
    before, after = velocity(keys, i - 1), velocity(keys, i + 1)
    leaving = tangent(before, v) if before else v
    arriving = tangent(v, after) if after else v
    third = float(keys[i + 1]["time"] - keys[i]["time"]) / 3
    points = [
        a,
        [x + y * third for x, y in zip(a, leaving)],
        [x - y * third for x, y in zip(d, arriving)],
        d,
    ]
    while len(points) > 1:
        points = [
            [x + (y - x) * share for x, y in zip(p, q)] for p, q in zip(points, points[1:])
        ]
    return points[0]


def camera_at(keys, time):
    if time <= keys[0]["time"]:
        return camera(keys[0])
    if time >= keys[-1]["time"]:
        return camera(keys[-1])
    i = max(i for i, key in enumerate(keys) if key["time"] <= time)
    a, b = keys[i], keys[i + 1]
    if a["time"] == time:
        return camera(a)
    share = float((time - a["time"]) / (b["time"] - a["time"]))
    line = lambda name: round(a[name] + (b[name] - a[name]) * share)
    start = matrix(a["rotation"])
    turn = times(matrix(b["rotation"]), back(start))
    log = math.log(a["focal_length"]) * (1 - share) + math.log(b["focal_length"]) * share
    found = {
        "position": [micro(x) for x in position(keys, i, share)],
        "rotation": quaternion(times(part_of(turn, share), start)),
        "focal_length": round(math.exp(log)),
        "sensor": a["sensor"],
        "focus_distance": line("focus_distance"),
    }
    if "f_stop" in a and "f_stop" in b:
        found["f_stop"] = line("f_stop")
    return found


def camera(key):
    return {name: value for name, value in key.items() if name != "time"}


def framing(sensor, focal_length, shape):
    """Tries the full width, and where the picture is too tall for the sensor
    then, the full height."""
    width = Fraction(sensor["width"])
    height = width * shape[1] / shape[0]
    if height > sensor["height"]:
        height = Fraction(sensor["height"])
        width = height * shape[0] / shape[1]
    view = lambda side: micro(math.degrees(2 * math.atan2(float(side), 2 * focal_length)))
    return {
        "width": micro(float(width) / 1e6),
        "height": micro(float(height) / 1e6),
        "horizontal_view": view(width),
        "vertical_view": view(height),
    }


# The table.

FULL_FRAME = {"width": 36_000_000, "height": 24_000_000}
SUPER_35 = {"width": 24_890_000, "height": 18_660_000}
STRAIGHT = [0, 0, 0, 1_000_000]


def key(time, position=(0, 0, 0), rotation=STRAIGHT, lens=35, sensor=FULL_FRAME, focus=4, stop=None):
    made = {
        "time": Fraction(time),
        "position": [micro(x) for x in position],
        "rotation": rotation,
        "focal_length": micro(lens),
        "sensor": sensor,
        "focus_distance": micro(focus),
    }
    if stop is not None:
        made["f_stop"] = micro(stop)
    return made


def yaw(degrees):
    return quaternion(about((0, 1, 0), degrees))


def tilt(degrees):
    return quaternion(about((1, 0, 0), degrees))


F = Fraction
PATHS = [
    (
        "the first key holds before it and the last after it",
        [key(1, (0, 1, 4)), key(3, (0, 1, 2))],
        [0, F(1, 2), 1, 2, 3, F(7, 2), 1000],
    ),
    (
        "it rests between two equal keys, however fast it comes and goes",
        [key(0, (0, 0, 9)), key(1, (0, 0, 3)), key(3, (0, 0, 3)), key(4, (6, 0, 3))],
        [F(1, 2), F(9, 10), 1, F(11, 10), 2, F(29, 10), 3, F(31, 10), F(7, 2)],
    ),
    (
        "keys may be unevenly spaced",
        [key(0), key(1, (3, 0, 0)), key(5, (4, 0, -2)), key(F(11, 2), (4, 1, -4)), key(8, (4, 1, -9))],
        [F(1, 2), F(3, 2), 3, F(9, 2), F(21, 4), 6, F(1001, 143)],
    ),
    (
        "a key more on a straight, even path changes nothing",
        [key(0), key(F(1, 3), (1, 2, 3)), key(1, (3, 6, 9))],
        [F(1, 6), F(1, 3), F(1, 2), F(2, 3)],
    ),
    (
        "it never goes past a key it turns back at",
        [key(0), key(2, (0, 0, -4)), key(3, (0, 0, 0))],
        [1, F(19, 10), 2, F(21, 10), F(5, 2)],
    ),
    (
        "a turn across 180 degrees takes the shorter way",
        [key(0, rotation=yaw(170)), key(2, rotation=yaw(-170)), key(3, rotation=yaw(-90))],
        [F(1, 2), 1, F(3, 2), F(5, 2)],
    ),
    (
        "a turn about two axes at once is even",
        [
            key(0, rotation=tilt(-30)),
            key(4, rotation=quaternion(times(about((0, 1, 0), 80), about((1, 0, 0), 20)))),
        ],
        [1, 2, 3],
    ),
    (
        "a zoom is even in log space",
        [key(0, lens=25), key(2, lens=100), key(3, lens=50)],
        [F(1, 2), 1, F(3, 2), F(5, 2)],
    ),
    (
        "focus and f-stop are linear, and the sensor is that of the key before",
        [
            key(0, focus=4, stop=2),
            key(2, focus=1, stop=8, sensor=SUPER_35),
            key(4, focus=2),
            key(6, focus=2, stop=4),
        ],
        [1, F(3, 2), 2, 3, 4, 5, 6],
    ),
]

FRAMINGS = [
    (sensor, lens, shape)
    for sensor, lens in [(FULL_FRAME, 35), (FULL_FRAME, 85), (SUPER_35, 24)]
    for shape in [(1920, 1080), (1080, 1080), (1080, 1920)]
]


def fraction(time):
    time = Fraction(time)
    return {"num": time.numerator, "den": time.denominator}


def on_the_wire(entry):
    return {"time": fraction(entry["time"]), "camera": camera(entry)}


table = {
    "paths": [
        {
            "what": what,
            "keys": [on_the_wire(entry) for entry in keys],
            "samples": [
                {"time": fraction(time), "camera": camera_at(keys, Fraction(time))}
                for time in moments
            ],
        }
        for what, keys, moments in PATHS
    ],
    "framings": [
        {
            "sensor": sensor,
            "focal_length": micro(lens),
            "format": {"width": shape[0], "height": shape[1]},
            "framing": framing(sensor, micro(lens), shape),
        }
        for sensor, lens, shape in FRAMINGS
    ],
}
TABLE.parent.mkdir(parents=True, exist_ok=True)
TABLE.write_text(json.dumps(table, indent=1) + "\n", encoding="utf-8", newline="\n")
print(f"wrote {TABLE}")
