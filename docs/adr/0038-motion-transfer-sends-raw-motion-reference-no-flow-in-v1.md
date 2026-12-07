# Motion Transfer sends the raw Motion Reference with an Animate or Replace mode, and v1 has no optical flow

The architecture spec has `studio-editing` extract skeletal pose, motion vectors and optical flow and "map" them onto a Character. Current Endpoints don't work that way (checked 2026-12-07). Every active motion-transfer Endpoint takes the raw driving video plus a Character image: fal Kling v3/v2.6 motion-control, ByteDance DreamActor v2, Runway Act-Two, Wan-Animate and MiniMax Recast. Only LTX 2.3 reference-video Endpoints accept a pre-extracted pose video. No request field on fal, Runway, Luma, Vertex, DashScope or BytePlus accepts optical flow or motion vectors. So `MotionTransfer { character refs, motion_reference: video + range, mode: Animate | Replace, prompt?, keep_audio, seed }` sends the Motion Reference itself, and Endpoints declare which modes they serve. In Animate, the Character performs in its own image's scene. In Replace, the Character is recast into the Motion Reference's scene. A Motion Reference is a role played by an imported video or a Take Input, trimmed on the Node, not a separate library.

## Considered Options

- **Always extract a Pose Track and send a skeleton video**: rejected. Only LTX-style Endpoints would qualify, losing every dedicated motion-transfer Model.
- **Separate Animate and Replace Capabilities**: rejected. The inputs are identical, and several Model families serve both.
- **A local optical-flow Capability in v1** (RAFT via OpenCV Zoo ONNX, BSD-3): deferred. Nothing remote consumes flow, and locally it would only refine seam blends, masks and deflicker.

## Consequences

- The pose Capability (DWPose locally, ADR-0022) outputs a **Pose Track** of per-Frame keypoints. The Draw Skeleton Cheap Node in `studio-editing` turns it into a pose Control Map video for pose-controlled generation, which is a separate path from Motion Transfer.
- No Endpoint takes a mask for Motion Transfer. Replace picks the person itself: the main character for Wan-Animate mix, left to right for Recast.
- There is no local Motion Transfer in v1, because there is no local video Model (ADR-0022). fal's Wan 2.2 Animate Endpoints retire on 2027-01-04, after which Kling, DreamActor, Act-Two and Recast remain.
- Extracted Pose Tracks are ordinary cached Node outputs. They become Assets only when pinned.
