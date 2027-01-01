#!/usr/bin/env python3
"""Makes the fixtures whose brightness goes above white. They are checked in, so
this runs only to change them: `pip install OpenEXR numpy`, `python make_bright.py`.

Each is 64x48 with a quadrant for each of a red of 0.5, a green of 1, a blue of
0.25 and a lamp, 40 times as bright as white. The OpenEXR ones are written by
OpenEXR's own library.
"""

from pathlib import Path

import numpy as np
import OpenEXR

HERE = Path(__file__).parent
WIDTH, HEIGHT = 64, 48


def quadrants(kind):
    picture = np.zeros((HEIGHT, WIDTH, 3), kind)
    picture[:24, :32] = (0.5, 0, 0)
    picture[:24, 32:] = (0, 1, 0)
    picture[24:, :32] = (0, 0, 0.25)
    picture[24:, 32:] = (40, 40, 40)
    return picture


def exr(name, compression, channels):
    header = {"compression": compression, "type": OpenEXR.scanlineimage}
    with OpenEXR.File(header, channels) as file:
        file.write(str(HERE / name))


def rgbe(color):
    brightest = max(color)
    if brightest == 0:
        return bytes(4)
    share, exponent = np.frexp(brightest)
    return bytes(int(c * share * 256 / brightest) for c in color) + bytes([exponent + 128])


def radiance(name, picture):
    """Packed as most programs do: each row's four parts one after another, and
    what repeats in them only once."""
    data = f"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {HEIGHT} +X {WIDTH}\n".encode()
    for row in picture:
        texels = [rgbe([float(c) for c in color]) for color in row]
        data += bytes([2, 2, WIDTH >> 8, WIDTH & 255])
        for part in range(4):
            values = [texel[part] for texel in texels]
            while values:
                run = next((i for i, v in enumerate(values) if v != values[0]), len(values))
                run = min(run, 127)
                data += bytes([128 + run, values[0]])
                values = values[run:]
    (HERE / name).write_bytes(data)


def main():
    half = quadrants(np.float16)
    exr("bright.exr", OpenEXR.ZIP_COMPRESSION, {"RGB": half})
    radiance("bright.hdr", quadrants(np.float32))
    # Only how bright it is, as 32-bit numbers and packed by wavelets.
    gray = quadrants(np.float32).max(axis=2)
    exr("luminance.exr", OpenEXR.PIZ_COMPRESSION, {"Y": gray})
    # Half see-through, whose colours are multiplied by that, and how far away
    # everything is beside it.
    channels = {name: half[:, :, i] * np.float16(0.5) for i, name in enumerate("RGB")}
    channels["A"] = np.full((HEIGHT, WIDTH), 0.5, np.float16)
    channels["Z"] = np.full((HEIGHT, WIDTH), 1234.5, np.float32)
    exr("layers.exr", OpenEXR.ZIPS_COMPRESSION, channels)


if __name__ == "__main__":
    main()
