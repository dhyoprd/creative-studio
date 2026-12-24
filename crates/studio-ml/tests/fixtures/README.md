# Test fixtures

| File | Source | Licence |
| --- | --- | --- |
| `yunet/face_detection_yunet_2026may.onnx` | [OpenCV Zoo](https://github.com/opencv/opencv_zoo/tree/48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_detection_yunet) at commit `48b10fa`, unchanged. SHA-256 `ebafce4e3c118d6554634be5c27ab333b4c047a9a8c3faf1d7cf93101c22f0f0`, the same as in the repository's Git LFS pointer | MIT, in [`yunet/LICENSE`](yunet/LICENSE) from the same folder |
| `rembrandt.png` | Rembrandt, *Self-Portrait*, 1660, [The Met 437397](https://www.metmuseum.org/art/collection/search/437397), from the museum's `DP-16323-001.jpg`. Scaled to 256 pixels wide and cut to 288 high | Public domain, [Open Access (CC0)](https://www.metmuseum.org/policies/open-access) |
| `depth/image.png` | 84 × 56 pixels of `rembrandt.png` | As above |
| `depth/expected.png` | Its depth map by the fixture weights, which are noise, as [`reference/`](../../reference/README.md) makes it | Made here |
| `face/expected.json` | What OpenCV's `FaceRecognizerSF` says of the face in `rembrandt.png` with the fixture weights, which are noise, as [`reference/`](../../reference/README.md) makes it. It identifies nobody | Made here |
| `pose/image.png` | Two figures with a blue light on the chest, drawn by a script. The fixture detector takes the lights for people | Made here |
| `pose/expected.json` | What DWPose's own code finds in it with the fixture weights, whose keypoints are noise, as [`reference/`](../../reference/README.md) makes it | Made here |

`face_detection_yunet_2026may.onnx` is YuNet's current default. It is the 2023
model exported again with a free input size, which ONNX Runtime needs to take
images of any size. The older file accepts only 640 × 640.
