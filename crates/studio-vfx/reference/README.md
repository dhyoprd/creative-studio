# Reference output

`edges.py` makes `tests/fixtures/outlines-*.png` from the public domain
painting `studio-ml/tests/fixtures/rembrandt.png`, with OpenCV's `Canny` and not
with this crate. The files are checked in, so it only runs when they change:

```sh
pip install opencv-python==4.13.0.92
python edges.py
```

The two numbers in a file's name are the low and the high threshold.
