# M2 desktop demo: Storyboard to Export

A hands-on tour of the desktop workspace using the in-process test Provider: create a project, build and run a Shot graph, play its Take, seed and play the Timeline, and export a WebM. All labels below are the ones the workspace shows.

## Prerequisites

- **Built FFmpeg** at `third_party/ffmpeg/dist` (run `third_party/ffmpeg/fetch.sh` or `third_party/ffmpeg/build.sh`). `studio-media` links it in process for decoding, encoding and the test Provider's output.
- **A desktop display** with a window system and GPU adapter that eframe/wgpu can present to.
- **No API keys and no network.** `--features test-provider` registers a deterministic local Provider (and the Test tint Node). Its Jobs are ~1.5 s when launched with the 1500 ms latency below, matching the M2 acceptance scenario; without the flag the desktop binary's test Provider latency defaults to 0 and Jobs finish almost immediately. Keep the Text to video `duration` at 1 second for a quick demo (the default is 4 seconds).

Launch the workspace:

```sh
cargo run -p studio-app --features test-provider -- --test-provider-latency-ms 1500
```

The window is titled **Creative Studio**. The top bar has **File**, **History**, and the three layout presets **Story**, **Shot** and **Edit**; **Story** is selected first.

## 1. Create a project

Choose **File → New Project…**. The **New Project** dialog opens with:

- **Name** — type a name, for example `Lighthouse`.
- **Folder** — click **Choose folder…** and pick a folder in the native dialog titled **Where to create the project**. Until a folder is chosen it shows **No folder chosen**.
- **Edit Rate** — defaults to **24 fps**.
- **Format** — defaults to **Vertical 9:16 (1080×1920)**; choose **Landscape 16:9 (1920×1080)** for this demo (**Square 1:1 (1080×1080)** and **Portrait 4:5 (1080×1350)** are also offered).

**Create** stays disabled until both a name and a folder are set; **Cancel** closes the form without creating anything. Click **Create**. The project bundle is created in the chosen folder and opens in the workspace.

The **Storyboard** panel shows the Script box, a **Scenes** heading with **Add Scene**, and an **Unplaced** area with **Add Shot**. Click **Add Scene** to create **Scene 1**. Click **Add Shot** on Scene 1's row to create **Shot 1** inside that Scene. Then click **Shot 1** to select it. (Shots created from the Unplaced area are not seeded onto the Timeline, so add this one inside the Scene.)

## 2. Build and compile the Shot graph

Click the **Shot** preset. With Shot 1 selected, the **Node Graph** panel's toolbar reads `Shot “Shot 1”` and offers **Add Node**, **Run**, **Run selected** and **Cancel**.

1. Use **Add Node** three times, choosing **Prompt**, **Text to video**, and **Test tint**. They appear on the canvas as `Prompt #1`, `Text to video #2` and `Test tint #3` (the menu also lists **Asset source**).
2. Click `Prompt #1`. The **Inspector** shows `Prompt (Node 1)` and its param `text` (accessible name **Param text**). Type a prompt such as `A lighthouse at dusk` and click outside the box to commit it.
3. Click `Text to video #2`. In the Inspector:
   - The param `duration` (accessible name **Param duration**) defaults to `4` seconds. Replace it with `1` (whole, fractional or decimal seconds are accepted; invalid input is refused with a message and the stored value is kept). Click outside the box to commit.
   - Tick **Output Node** so the Run yields a Take.
   - **Endpoint** shows `Routed automatically`; its list offers `test/text-to-video · local · $0.01`. Leave it automatic. A **Re-roll** button sits below for a new seed.
4. Wire the Nodes by dragging between pins:
   - Drag `Prompt #1`'s `text` output pin to `Text to video #2`'s `prompt` input pin.
   - Drag `Text to video #2`'s `video` output pin to `Test tint #3`'s `frames` input pin, so the tint can execute when the graph runs. (A connection between mismatched port types is refused and the reason is shown, e.g. `Can't connect text to frames`.)

Compilation is automatic after each graph change. Once the graph compiles, the Node Graph toolbar shows **Estimated cost $0.01** in monospace; compile errors, if any, appear in red and the toolbar reads **Estimated cost unknown until the graph compiles**.

## 3. Run the Shot and play the Take

Click **Run** in the Node Graph toolbar. (**Run selected** runs only the selected Node and the Nodes feeding it; **Cancel** is enabled while a Run is starting, running or cancelling.)

- While the test Provider's Job is in flight the status reads **Running** (and **Cancelling** after **Cancel**). With the 1.5 s latency, wait for the job to finish.
- On success the status reads **Run succeeded**, each Node on the canvas is marked **Executed** (a second Run of unchanged inputs shows **Cache hit (memory)** or **Cache hit (disk)** with no new Job), and the **Takes** section in the Inspector lists **Take 1** marked **Selected**. The Storyboard row for Shot 1 reads **1 Take, one selected**.
- To make another Take, click **Re-roll** on `Text to video #2` and **Run** again. Earlier Takes then show a **Select** button beside them so you can switch the selected Take.

The Take starts playing in the **Preview Viewport** (click **Shot 1** in the Storyboard to restart it if needed). With the viewport's playback target active:

- **Space** pauses and resumes.
- **ArrowLeft** / **ArrowRight** step one frame.
- **Home** seeks to the first frame; **End** seeks to the last frame.

Starting, pausing, stepping and seeking playback never change the project or its revision.

## 4. Seed and play the Timeline

Click the **Edit** preset. The **Timeline** panel spans the area below the **Preview Viewport**. Before anything is placed it reads **No Clips yet** with the hint **Seed the Timeline from the Storyboard, or add a Track**. Its toolbar has **Seed Timeline**, **Add Track**, **Export…**, **Zoom out**, **Zoom in**, and the playhead timecode (e.g. `00:00:00:00`).

Click **Seed Timeline**. Every Shot that sits in a Scene and has a selected Take is placed end to end on a new **Video 1** track, with captions such as `Clip 1: Shot 1, Take 1`.

- Shots in Scenes without a Take are skipped. When anything is skipped, a notice appears at the bottom left, for example `Seeded the Timeline. Skipped, with no Take yet: “Shot 2”.` (or `Nothing was seeded. Skipped, with no Take yet: …` if none could be placed); click **Dismiss** to clear it. If every Shot in a Scene is placed, no notice is needed. Seeding again with nothing left to place reports `Nothing to seed: no Shot in a Scene is waiting to be placed.`
- Seeding is one undo step: **Ctrl/Cmd+Z** (or **History → Undo**) removes the seeded cut in a single step; **Redo** restores it. **Add Track** adds another track (e.g. **Video 2**).

**Play and scrub the Timeline:**

- Click or drag on the **Timeline ruler** to move the playhead; the Timeline takes focus and starts Timeline playback in the **Preview Viewport** (the top-most Track under the playhead is shown). Clicking a Clip selects it and also starts Timeline playback from the playhead. The toolbar's timecode follows the playhead.
- **Space** pauses and resumes; **ArrowLeft** / **ArrowRight** step one frame; **Home** jumps to the first frame and **End** to the last frame of the Timeline.
- Dragging a Clip moves it, dragging its edges trims it, and **Delete**/**Backspace** removes a selected Clip; those edits do change the project and can be undone. Playback, scrubbing, pausing, stepping and seeking never bump the project's revision, and moving a Clip while the Timeline plays replans the playing stream.
- Clicking a Shot in the Storyboard (or selecting a non-Clip item) returns the viewport to the selected Shot's Take.

## 5. Export the Timeline

With the **Edit** preset active, click **Export…** in the Timeline toolbar. The **Export Timeline** dialog opens centered:

- **Range** — **Whole Timeline** (default) or **In/out range**. Choosing **In/out range** shows **In** and **Out** timecode boxes; invalid values are reported as **In is not a valid timecode**, **Out is not a valid timecode**, or **Out must be after In**.
- **Codec** — **AV1** or **VP9** (default **VP9**).
- **Path** — click **Choose path…** to open the native save dialog titled **Export video**, pre-filled with `Timeline.webm` (filter **WebM video**). Until a path is chosen the dialog shows **No path chosen**, and **Start Export** is disabled.
- Click **Start Export**. The status goes **Starting export…**, then **Exporting… N%** beside a progress bar and a **Cancel Export** button. Clicking **Cancel Export** requests a stop, shows **Cancelling…**, and ends with **Export cancelled** (or reports a cancel failure while the Export keeps running).
- On completion the dialog shows **Export succeeded** (or **Export failed: <reason>**). **Close** dismisses the dialog; the dialog stays open with the outcome until closed. The file is a WebM written to the chosen path.

## Run record

This walkthrough was run once by hand on a Windows desktop (1920x1080) with the command above, using the test Provider at 1500 ms latency, a new **Landscape 16:9 (1920x1080)** project at **24 fps**, and the default 4-second **Text to video** duration:

- **Creative Studio** opened at **Story** with **No project open**; **File → New Project…** accepted the name and folder, chose **Landscape 16:9 (1920x1080)**, and created the `.studio` bundle.
- The Storyboard created **Scene 1** with **Shot 1** inside it; the **Shot** preset showed the Node Graph.
- **Add Node** added **Prompt**, **Text to video** and **Test tint**; entering the Prompt text, ticking **Output Node** and dragging both wires compiled the graph and showed **Estimated cost $0.01**.
- **Run** finished with **Run succeeded**, every Node **Executed**, and **Take 1** marked **Selected**; the Preview Viewport played the Take.
- The **Edit** preset's **Seed Timeline** made **Video 1** with **Clip 1: Shot 1, Take 1**; **Ctrl+Z** removed the whole cut in one step and **Ctrl+Y** restored it.
- Clicking the ruler started Timeline playback and moved the playhead; **Space** paused it; **Home**, **ArrowRight**, **End** and **ArrowLeft** moved the playhead to the expected frames without creating an edit.
- **Export… → Export Timeline** defaulted to **Whole Timeline** and **VP9**; **Choose path…** opened the save dialog with `Timeline.webm`; after choosing a path, **Start Export** reported **Export succeeded** and wrote a playable WebM to that path.

Use these observable outcomes to repeat or hand-verify the demo:

- [ ] `cargo run -p studio-app --features test-provider -- --test-provider-latency-ms 1500` opens a window titled **Creative Studio** with presets **Story**, **Shot**, **Edit** and a **File** menu containing **New Project…**.
- [ ] **New Project** shows **Name**, **Folder**, **Choose folder…**, **No folder chosen** initially, **Edit Rate** at **24 fps**, **Format**, **Create** and **Cancel**; **Create** is disabled until name and folder are set; choosing **Landscape 16:9 (1920×1080)** and clicking **Create** opens a project.
- [ ] Storyboard shows **Scenes** with **Add Scene**; clicking it creates **Scene 1**; **Add Shot** on Scene 1 creates **Shot 1** inside it; clicking **Shot 1** selects it.
- [ ] In the **Shot** preset, **Add Node** lists **Prompt**, **Text to video**, **Test tint**; adding them draws nodes titled **Prompt #1**, **Text to video #2**, **Test tint #3**.
- [ ] Selecting `Prompt #1` shows Inspector **Param text**; typing text stores it. Selecting `Text to video #2` shows **Param duration** at `4`, **Output Node**, **Endpoint** at `Routed automatically` (with `test/text-to-video · local · $0.01` in its list) and **Re-roll**; setting `duration` to `1` and ticking **Output Node** persists.
- [ ] Dragging `Prompt #1` `text` → `Text to video #2` `prompt` and `Text to video #2` `video` → `Test tint #3` `frames` wires them; the Node Graph toolbar shows **Estimated cost $0.01** with no red compile errors.
- [ ] Clicking **Run** shows **Running**, then **Run succeeded**; all three nodes show **Executed**; Inspector **Takes** lists **Take 1** as **Selected**; Storyboard shows **1 Take, one selected**.
- [ ] Preview Viewport plays the Take; **Space** stops and resumes it; **ArrowRight**/ **ArrowLeft** change the frame by one step and **Home**/**End** jump to the first/last frame; **History → Undo** still points at the last real edit, showing playback added no project change.
- [ ] **Edit** preset shows an empty Timeline with **No Clips yet**, **Seed Timeline**, **Add Track**, **Export…**; clicking **Seed Timeline** creates **Video 1** with `Clip 1: Shot 1, Take 1`; a Shot in a Scene with no Take is named in the skipped notice; **Ctrl/Cmd+Z** clears the whole cut in one step.
- [ ] Clicking or dragging the Timeline ruler moves the playhead (timecode updates) and plays the Timeline in the Preview Viewport; clicking the Clip also starts playback; **Space**, arrows, **Home**/ **End** behave as above; none of these controls add an undoable edit; dragging the Clip does and can be undone.
- [ ] Timeline **Export…** opens **Export Timeline** showing **Whole Timeline**, **In/out range**, **AV1**, **VP9**, **Choose path…**, **No path chosen**, **Start Export**, **Close**; choosing a path opens the **Export video** save dialog with `Timeline.webm`; **Start Export** shows progress and **Cancel Export**, and a normal run ends **Export succeeded** with a playable WebM at the chosen path; cancelling ends **Export cancelled**.
