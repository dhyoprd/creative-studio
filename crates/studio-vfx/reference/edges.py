"""Makes the outlines that `studio-app/tests/edges.rs` compares with, using
OpenCV's own Canny on the picture's RGB samples."""

from pathlib import Path

import cv2

CRATES = Path(__file__).resolve().parents[2]
PICTURE = CRATES / "studio-ml/tests/fixtures/rembrandt.png"
FIXTURES = CRATES / "studio-vfx/tests/fixtures"

picture = cv2.cvtColor(cv2.imread(str(PICTURE)), cv2.COLOR_BGR2RGB)
for low, high in [(100, 200), (20, 60)]:
    outlines = cv2.Canny(picture, low, high)
    file = FIXTURES / f"outlines-{low}-{high}.png"
    cv2.imwrite(str(file), outlines, [cv2.IMWRITE_PNG_BILEVEL, 1])
    print(file.name, int((outlines > 0).sum()), "samples are white")
