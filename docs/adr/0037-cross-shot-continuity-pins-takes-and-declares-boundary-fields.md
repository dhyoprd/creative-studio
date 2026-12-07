# Cross-Shot continuity pins another Shot's Take, and Boundary Frames, loops and lead-ins are declared request fields

Continuing Shot A in Shot B, or looping a Shot, needs B's graph to use A's media without edges between graphs (ADR-0006) and without B regenerating on its own when A changes. So a **Take Input** is a built-in `studio-core` Node, next to Output Nodes. It names a Shot and one of its Output Nodes, and pins the Asset hash it last resolved. B is **Stale** when that hash is no longer an Asset of A's selected Take. "Update" re-pins as an undoable graph edit, so a compile never changes silently and B's graph alone reproduces its Run. Boundary constraints are typed request fields (ADR-0019), handled like Control Maps (ADR-0022): Endpoints declare support and Routing hard-filters on it.
- `first_frame` and `last_frame` (**Boundary Frames**) are accepted by almost every current image-to-video Endpoint.
- `loop: bool` is served natively (Luma's `loop`) or `via_boundary_frames`, where the adapter sends the start image as both first and last frame. No Endpoint documents first == last as a loop.
- `lead_in` is a clip of context, accepted by LTX 2.3 extend (1–20 s), Wan 2.7 `first_clip`, Gemini Omni extend and MiniMax H3 extend.

## Considered Options

- **Following the live selection**: rejected. B's next Run would quietly use new media, and a Shot's graph would not say what it ran on.
- **Dedicated FirstLastFrame or Loop Capabilities**: rejected. Boundaries are constraints on the existing video Capabilities, not different kinds of generation.
- **Loops by local post-process only**: rejected as the main route, because a crossfade cannot hide a large mismatch. It stays as the optional Seam Blend.
- **Extending into one Take that holds A's Frames too**: rejected. A's Frames would then sit in B's Take and duplicate A's Clip.

## Consequences

- Continuing another Shot by default sends A's last Frame (Take Input → Frame At) as B's first Boundary Frame. A `lead_in` (Take Input → Trim to the last N seconds) is optional for Endpoints that declare it. Adapters always return only the new Frames.
- A looping text-to-video Shot needs a start image, so its Recipe generates a still first. Seam Blend is a CPU Cheap Node that crossfades N Frames at the wrap. A flow-warped blend comes after v1.
- Take Input also serves features other than `studio-editing`, such as 3D and audio, and any unit that owns a Node Graph and yields Takes.
- Frame At, Trim and Seam Blend are `studio-editing` Cheap Nodes.
