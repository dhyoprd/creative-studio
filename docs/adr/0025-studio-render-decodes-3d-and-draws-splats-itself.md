# studio-render is the only place 3D Assets are decoded, and it draws Gaussian splats with its own renderer

`studio-ui` may depend on `studio-render` but not on `studio-3d` (ADR-0003). The Set Viewport and the offline Render Set Node also have to draw the same thing. So `studio-render` decodes every 3D Asset and uploads it to the GPU, just as only `studio-media` decodes video and audio (ADR-0015). `studio-3d` is a feature that holds the Nodes (Render Set, depth-to-mesh, image-to-3D Job Nodes, import checks) and calls `studio-render` for parsing. Meshes and splats have to share one depth buffer. No Rust splat renderer is both maintained as a library and able to composite with our meshes: `wgpu-3dgs-core` is small and has no LOD, and brush depends on burn from git. So `studio-render` has its own splat path: a compute preprocess, then a per-frame GPU radix sort, then blending against the mesh depth. It borrows from `wgpu-3dgs-core` and brush, whose MIT/Apache licences allow that.

## Considered Options

- **`studio-3d` parses and hands GPU-ready data to `studio-render` through a new core trait**: rejected. It adds a seam for no gain, and `studio-ui` would still need `studio-app` to inject 3D decoding.
- **Depending on `wgpu-3dgs-core` for splat drawing**: rejected. It is a 66-star project coupled to our wgpu version, and its output would still need compositing with mesh depth.
- **Meshes only in v1**: rejected. Two fal Endpoints already return splats, and captured environments are mostly splats.

## Consequences

- **Accepted formats.** Meshes come as `.glb` or `.gltf`, read with the `gltf` crate. We decode Draco (`draco-core`) and meshopt (`meshopt`) ourselves, and refuse KHR_texture_basisu. Splats come as 3DGS `.ply` (SH degree 0–3), `.spz` v2–4 (our own reader, since current Rust crates predate the zstd-based v4), and `.glb` with the ratified KHR_gaussian_splatting extension. OBJ, FBX, USDZ, `.splat` and SOG are refused, and Endpoints are asked for GLB.
- **Ingest.** Imported files are stored byte-exact as Assets. The one exception is a multi-file `.gltf`, which is repacked losslessly into a single `.glb` so the Asset is one blob. Decoded and GPU-ready forms are evictable cache keyed by the blob hash.
- **Orientation.** Each Asset's manifest entry carries an orientation and scale correction into glTF axes and metres. The importer sets it from the format's known convention (for example OpenCV-axis `.ply` splats), and the user can adjust it once. glTF's axes are x to the left, y up and z to the front, which is how Niantic's and PlayCanvas' converters turn splats into it, so one splat stands the same way whatever format it came in. It is applied wherever the Asset is drawn or measured, so every Set Piece of that Asset agrees and a Set Piece transform only stages the Asset.
- **No LOD in v1.** The importer warns when a splat count exceeds a budget, and refuses more than ten million Gaussians. The Set Viewport and Render Set use the same renderer at full detail.
- **Shading.** Meshes use glTF metallic-roughness PBR, the `gltf` crate's supported KHR_materials subset where practical, image-based lighting from the environment, and punctual lights. There are no shadows in v1. Splats use their own spherical-harmonics colour and ignore lights.
- Like other `studio-render` Nodes, Render Set output may differ by a few ULPs across GPUs under one cache key (ADR-0017).
