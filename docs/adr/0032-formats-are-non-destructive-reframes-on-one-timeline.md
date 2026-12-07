# Formats are non-destructive Reframes on one Timeline, and the primary Format sets the generation aspect

The architecture spec's Format Adapters "auto-crop, re-frame, and restructure" video for TikTok, Reels, Shorts and widescreen. We don't make reframing produce new media. A project lists one or more Formats (an aspect ratio and a resolution), one of them primary, all delivered from the project's single Timeline. For each non-primary Format, a Clip may carry a Reframe: crop-window keyframes in Clip-local time. `studio-render`'s compositor applies it at playback and Export, and Export picks a Format. Nothing is re-encoded, no Run starts and no Take or Asset is made, so a Reframe can be changed at any time for free and is undone like any other edit. Generating in one aspect and cropping to a very different one throws most of the frame away (16:9 to 9:16 loses about 68%), so the primary Format also sets the aspect that Shots are generated in.

## Considered Options

- **A reframe Node that writes cropped video as a new Take per Format**: rejected. It multiplies Takes per Format, re-encodes media, and conflicts with Clips following one selected Take.
- **Generative outpainting to each Format**: rejected for v1. Every Format would cost money and produce Takes that differ from each other.
- **One Timeline per Format**: rejected for v1. Edits would have to be kept in sync by hand. Per-Format edits (different cuts or durations per platform) are post-v1.
- **Always generating widescreen and reframing everything else from it**: rejected because of the lost frame area.

## Consequences

- Format and Reframe are core project types, changed by commands (ADR-0008). `studio-biz` owns auto-reframe. `studio-render` only applies a crop window.
- Without a Reframe, a Clip is centre-cropped to fill the Format. A warning shows when a crop window is smaller than the output resolution.
- Auto-reframe finds the subject with YuNet faces and DWPose bodies (ADR-0022), run as local analysis Jobs outside any Run. It holds the crop still where the subject is stable and eases between positions, and writes the result as one undoable command, not a Draft, because it costs nothing.
- A Reframe records the hash of the source media it was tracked on. When the Clip's Shot selects another Take, the keyframes are kept and flagged out of date until the user re-tracks. They are never rewritten silently.
- Platform presets (TikTok, Reels, Shorts, plus Widescreen 16:9, Square 1:1 and Portrait 4:5) are versioned data. A preset creates a Format and attaches a safe-zone overlay and a maximum-duration warning that never blocks Export. The three vertical platforms share a single 9:16 Format.
- Generation Nodes default to the primary Format's aspect, resolved at compile into the typed request (ADR-0019). Changing the primary Format therefore changes cache keys for the next Run, but existing Takes stay and nothing becomes Stale. Endpoints declare the aspects they support. Routing prefers an exact match, otherwise the nearest wider aspect with a fit warning, and the Clip is reframed.
