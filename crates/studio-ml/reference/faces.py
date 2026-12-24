"""Runs OpenCV's own face recognition, which SFace's publisher uses, to compare
the local Provider's with. See README.md.

    faces.py <YuNet's file> <SFace's file> <image> <output>

It finds the surest face in the image, embeds it, and writes the embedding as
`studio_core::FaceEmbedding` does: a vector of length 1, in whole millionths.
"""

import json
import sys

import cv2
import numpy as np


def main(yunet, sface, image, output):
    image = cv2.imread(image)
    height, width = image.shape[:2]
    faces = cv2.FaceDetectorYN.create(yunet, "", (width, height), 0.6).detect(image)[1]
    recognizer = cv2.FaceRecognizerSF.create(sface, "")
    upright = recognizer.alignCrop(image, faces[0])
    embedding = recognizer.feature(upright).flatten().astype(np.float64)
    embedding /= np.linalg.norm(embedding)
    with open(output, "w") as file:
        json.dump([round(number * 1e6) for number in embedding], file)
        file.write("\n")


if __name__ == "__main__":
    main(*sys.argv[1:])
