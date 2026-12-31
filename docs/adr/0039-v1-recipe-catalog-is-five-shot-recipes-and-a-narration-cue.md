# The v1 Recipe catalog is five still-first Shot Recipes and one Narration Cue Recipe, and M11 waits for all of them

ADR-0021 has the agent pick a Recipe for every Shot, but it left open which Recipes exist. That choice sets which feature milestones M11 Agent waits on. v1 ships six Recipes, all in `studio-agent` and all tested together: **Standard Shot**, **Dialogue Shot**, **Continue Shot**, **Loop Shot** and **Restyle Shot**, plus one **Narration Cue**. Every Shot Recipe that generates fresh picture works still-first: TextToImage makes a still, and ImageToVideo animates it. The still carries Character Lock references, gives a cheap image to review before video spending, and is the start image a loop needs (ADR-0037). There is no direct TextToVideo Recipe. Between them the Recipes need Node types from M3, M4, M5 and M7, so **M11 is blocked by M3, M4, M5 and M7**, and by none of M6, M8, M9 or M10.

## Catalog

| Recipe | Node chain | Needs |
|---|---|---|
| Standard Shot | TextToImage → ImageToVideo, with the Camera Path from the Set source Node and Character references on both requests → Output video | M3, M4 |
| Dialogue Shot | Standard Shot, plus one TextToSpeech per line in its Character's Voice, laid out back to back by Mix offsets. Only the Brief's one on-screen speaker drives LipSync on the video, and every other line is off-screen audio. Output: video and Dialogue audio | + M5 |
| Continue Shot | Take Input → Frame At (last Frame) → `first_frame` of ImageToVideo; an optional `lead_in` (Take Input → Trim), off by default | + M7 |
| Loop Shot | still → ImageToVideo with `loop: true`. Seam Blend is not included | + M7 |
| Restyle Shot | source (a Take Input or an imported Asset) → DepthEstimation Control Map and Frame At(0) → depth-controlled still → depth-controlled ImageToVideo | + M4, M7 |
| Narration Cue | TextToSpeech in the Cue Brief's Voice → Alignment, only when the Endpoint returns no word timings → Output audio and word timings | + M5 |

## Decisions

- **The still is never an Output Node.** Takes hold only deliverable video and audio. A partial Run previews the cached still, and the user pins it to keep it.
- **One on-screen speaker per Dialogue Shot.** A two-hander becomes a shot/reverse-shot pair. The agent sizes the Shot's duration to cover its lines, as it does for Narration (ADR-0026). A Recipe never asks a native-audio Endpoint to speak Dialogue (ADR-0027).
- **Missing Voices are proposed.** When a speaking Character or a narrator has no Voice, the Draft proposes a Voice described from the Script and warns. The user may add reference audio before running anything.
- **A Take Input may start unpinned.** A fresh decomposition drafts a Continue Shot before the Shot it continues has a Take. The Continue Shot cannot compile until that Shot has a selected Take and the user presses Update. Nothing is pinned automatically (ADR-0037).
- **Restyle is user-invoked.** A Script rarely asks for a restyle and cannot name its source, so decomposition never picks Restyle. The user asks to restyle a Shot or an imported video with a style prompt. The Draft adds a new Shot with the source's duration, right after its source in the same Scene, or unplaced when the source is imported. The Timeline is left alone. The Shot Brief carries the restyle source. Depth is the only default control.
- **The Set source Node lands in M4**, resolving the camera and Camera Path, so no Shot Recipe depends on M6. M6 widens what it resolves to the full Set.

## Considered Options

- **A direct TextToVideo Shot Recipe, alone or next to still-first**: rejected. It would lose the review still and the reference-carrying image, and it adds a second base shape to test.
- **TalkingVideo for Dialogue**: rejected. It drops Camera Moves. TalkingVideo stays a Node users wire by hand.
- **Lip-syncing every on-screen speaker**: rejected for v1. It needs face targeting per pass.
- **Text-to-3D, Motion Transfer, Set-staged (Render Set Control Map) and masked-edit or VFX Recipes**: excluded. No Shot Brief asks for a Set Piece, a Motion Reference, Set staging or an edit target, so users wire these by hand. This amends ADR-0024's "Text-to-3D is a Recipe".
- **Music or ambience Cue Recipes**: excluded. ADR-0026 keeps those Cues user-authored in v1.
- **Splitting the catalog across milestones**, with M11 shipping only the M3/M4 Recipes and later Recipes landing as tickets in M5 and M7 after M11: rejected. M4–M10 run in parallel, so waiting is short, and one catalog is tested as a whole.
- **Auto-pinning a Continue Shot's Take Input to the first Take that appears**: rejected. It would break ADR-0037's rule that only Update re-pins.
