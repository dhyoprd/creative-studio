"""Runs DWPose's own code, to compare the local Provider's with. See README.md.

    dwpose.py <the publisher's code> <the detector's file> <the pose Model's file>
              <image> <output>

The first is a folder with `onnxdet.py` and `onnxpose.py`. It writes what
`studio_core::PoseTrack` does for an image: each keypoint as x, y and how sure
it is, in whole millionths.

The Models learnt from different orders of the colours, so each gets the
picture in its own. Where the detector finds nobody, this says nobody, though
the publisher's code would take the whole picture for a person.
"""

import json
import sys

import cv2
import onnxruntime


def main(code, detector, pose, image, output):
    sys.path.insert(0, code)
    from onnxdet import inference_detector
    from onnxpose import inference_pose

    detector, pose = (
        onnxruntime.InferenceSession(file, providers=["CPUExecutionProvider"])
        for file in (detector, pose)
    )
    blue_first = cv2.imread(image)
    height, width = blue_first.shape[:2]
    red_first = cv2.cvtColor(blue_first, cv2.COLOR_BGR2RGB)
    boxes = inference_detector(detector, blue_first)
    people = []
    if len(boxes):
        for places, scores in zip(*inference_pose(pose, boxes, red_first)):
            points = [
                [
                    round(float(x) / width * 1e6),
                    round(float(y) / height * 1e6),
                    round(min(max(float(score), 0.0), 1.0) * 1e6),
                ]
                for (x, y), score in zip(places, scores)
            ]
            people.append(
                {
                    "body": points[:17],
                    "feet": points[17:23],
                    "face": points[23:91],
                    "left_hand": points[91:112],
                    "right_hand": points[112:],
                }
            )
    with open(output, "w") as file:
        json.dump([{"pts": {"num": 0, "den": 1}, "people": people}], file)
        file.write("\n")


if __name__ == "__main__":
    main(*sys.argv[1:])
