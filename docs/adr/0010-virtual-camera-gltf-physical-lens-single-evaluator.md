# The virtual camera uses glTF axes and a physical lens, is evaluated once in core, and is converted only at Provider-adapter edges

Each Set has exactly one virtual camera, and its Camera Path holds absolute keyframes of the full camera state: position, orientation quaternion, focal length in mm, sensor size in mm (default 36×24), focus distance, and an optional f-stop. Keyframe times are Shot-local and independent of frame rate. World space follows glTF: right-handed, Y-up, the camera looking down −Z, units in meters. The camera types and a single evaluator that samples a Camera Path per output frame live in `studio-core`. The `studio-render` preview and every ML conditioning payload use that same evaluator, so what the user previews is what gets sent. Most camera-conditioned video models expect OpenCV axes (+Z forward, Y down), and many cloud APIs accept only symbolic moves. We still keep glTF as the stored convention, because it matches the `.glb`/`.gltf` assets `studio-3d` ingests, `glam`, and the transform gizmo. Provider adapters convert at the edge into OpenCV-convention extrinsics and intrinsics, Plücker rays, or derived Camera Moves, and report a fit warning when the conversion loses information.

## Considered Options

- **OpenCV convention as canonical**: rejected. It is native to ML models but awkward for rendering, gizmos, and glTF import, and the ML side converts once per payload anyway.
- **Vertical FOV instead of a physical lens**: rejected because it cannot tell zoom (a change in focal length) apart from a change in framing, which cinematographic language and Provider camera controls both depend on.
- **Parametric moves or baked per-frame poses as storage**: rejected. Camera Moves are authoring presets that write keyframes, and they are also derived from a Camera Path for symbolic Providers.

## Consequences

- Reverse-Z and infinite projection are internal to `studio-render` and never stored.
- Interpolation is per channel: a spline for position, slerp for rotation, and log space for focal length.
- Camera edits are project commands that dirty the Set's source Node in the Node Graph, so cache invalidation treats them like any other edit.
- Re-timing a Clip on the Timeline never rewrites camera keyframes.
