# ONNX Runtime

`studio-ml` runs its ONNX Models on Microsoft's official ONNX Runtime
([ADR-0035](../../docs/adr/0035-one-installer-vendor-runtimes-hash-pinned-and-fetched-from-their-publishers.md)).
We don't build it, and nothing links it: the `ort` crate loads the library when
a Model first needs it. We never use the builds `ort` can download from pyke,
and `cargo-deny` rejects the features that would (see `deny.toml`).

| File | What it is |
| --- | --- |
| [`versions.env`](versions.env) | The version, and each OS's NuGet package with its SHA-256 |
| [`fetch.sh`](fetch.sh) | Downloads this OS's package, checks it, and unpacks the libraries and licences into `dist/` |

## Getting it as a developer

Run this once, and again after a pin changes. `studio-ml`'s tests need it:

```sh
third_party/onnxruntime/fetch.sh          # CPU everywhere, and CoreML on macOS
third_party/onnxruntime/fetch.sh --cuda   # also the CUDA provider library
```

`.cargo/config.toml` points `ONNXRUNTIME_LIB_DIR` at `dist/lib`. Without that
variable the app looks for the library beside its own program. The packages
hold macOS on Apple silicon (14 or later), Linux x64 (glibc 2.28 or later) and
Windows x64. The Windows library needs the Visual C++ runtime.

## Telemetry is off

Microsoft's builds collect telemetry by default, and ADR-0035 allows none. It
takes two switches, and `studio_ml::onnx_runtime` insists on both:

- The macOS and Linux libraries write a device id to the user's home folder and
  open an uploader **as soon as they start**. Only the environment variable
  `ORT_DISABLE_TELEMETRY=1`, set beforehand, stops that. `OnnxRuntime::load`
  refuses to load without it. `.cargo/config.toml` sets it for `cargo run` and
  `cargo test`, and `studio-app` sets it itself at the top of `main`.
- The Windows library has no uploader, but it offers trace events to the OS.
  `OnnxRuntime::load` turns those off through the API.

## Checking CUDA by hand

CI has no GPU. On a Linux or Windows machine with an NVIDIA driver 580 or newer,
CUDA 13 and cuDNN 9 on the library path:

```sh
third_party/onnxruntime/fetch.sh --cuda
cargo run -p studio-ml --features cuda --example yunet -- cuda
```

It prints the face it found, and fails if any part of the Model would run on the
CPU. The numbers should match `cargo run -p studio-ml --example yunet -- cpu`.

## Changing the version

Edit `versions.env`, then read the new version's `Privacy.md` for changes to the
switches above. `ort` accepts the ONNX Runtime minor version it was made for and
later ones, so check which that is.
