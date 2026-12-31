# M4 desktop demo: direct a Shot

A tour of what M4 adds to the desktop workspace, with your own fal account: move a Shot's camera, put a Character in it, see what each Endpoint makes of both, and let a still follow the layout of another picture. It follows the seven steps of [the M4 spec](https://github.com/dhyoprd/creative-studio/issues/186). All labels below are the ones the workspace shows. `tests/acceptance.rs` checks the same story without a key, against a stand-in for fal and made-up faces.

## What it costs

About **$0.43** at fal, if every step is done once and as written. The extra in step 5 adds $0.23, so at most **$0.67**. The estimates come from the catalogue in `crates/studio-ml/src/fal/models.rs`. With your key, the app asks fal once a day what its Models cost now. If the screen shows other amounts than this page, go by the screen.

| Step | Job | Goes to | Costs |
| --- | --- | --- | --- |
| 6 | Still of Mara, 3413×1920 | Seedream 4.5 Edit | $0.04 |
| 6 | Video of her, 4 s at 720p | Kling 4 Flash, with references | $0.376 |
| 7 | Still by a depth map, 1920×1080 | Z-Image Turbo ControlNet | $0.0134784 |
| 5, extra | Still, 1920×1080 | Z-Image Turbo | $0.010368 |
| 5, extra | Video along the exact path, 107/24 s at 480p | MiniMax H3 Max camera controls | $0.222916667 |
| 3, 6 | Finding and comparing faces, on this machine | | nothing; a download of 39 MB |
| 7 | Depth map, on this machine | | nothing; a download of 99 MB |

## Prerequisites

- All that [the M3 demo](demo-m3.md#prerequisites) lists, with at least $1.00 of credit at fal.
- **Four photos of one person**, PNG or JPEG, each at least 300 pixels wide and high. They are sent to two Endpoints at fal in step 6, so take somebody who agrees to that. One should show a large, sharp face from the front. In one the person should be small, or beside somebody else, so that there is something to crop.
- **A picture with clear depth**, for step 7, such as a street or a room. It stays on your machine; its depth map doesn't.

Launch the workspace **without** `--features test-provider`:

```sh
cargo run --release -p studio-app
```

Create a project under **File → New Project…**, with **24 fps** and **Landscape 16:9 (1920×1080)**. **Add Scene**, and **Add Shot** on Scene 1's row twice, for **Shot 1** and **Shot 2**. Set your fal key as in [step 1 of the M3 demo](demo-m3.md#1-paste-the-key). In **File → Project Settings…**, choose **At most** under **Budget** and enter `1.00`.

## 1. Look through the camera

Select **Shot 1**, click the **Shot** preset and then the tab **Set Viewport**, beside the Node Graph.

- **Outside** shows the ground grid and the Shot's camera on it. Every Shot has one from the start, 1.6 m high. Drag to look around, scroll to go nearer, and click **Reset view** to return.
- **Lens** shows what the camera films, in the shape of the project's Format.

## 2. Move it

1. Click **Add Move** and choose **Dolly** and **In**, by `1 m`, from `0 s` for `3 s`. Click **Add**. The camera's path is drawn in the viewport, the strip below it has a key at each end, and the playhead is at 3 s.
2. Click **Add Move** again and choose **Pan** and **Right**, by `20°`, from `3 s` for `1 s`. Click **Add**.
3. In **Outside**, click a key in the strip and drag the camera's handles. The path follows. The whole drag is one step in **History**: choose **History → Undo**, and it is back.
4. Drag along the strip to scrub. In **Lens** the ground comes nearer for three seconds, and then moves to the left as the camera turns right.

## 3. Create a Character

Import your four photos with **Import…** in the **Assets** panel. Click the tab **Characters**, beside the Inspector, and then **Add Character**. Name it `Mara` and drag the photos onto it from the Assets panel.

1. The panel says that the face Models are needed, a download of 39 MB, and under which licences. Click **Get the face Models…** and **Download** both in **Settings**, once for all projects. Then close Settings.
2. **Looking at the images…** appears by itself, and then **Suggested**: the order in which to send them, and a crop for each. It says of an image if it has **No face found**, **Shows 2 faces** or **May be somebody else**. **Faces are looked for on this machine only.**
3. Nothing has changed yet. Untick a crop or send an image **Earlier** if you know better, and click **Accept**. The first image is now the **Main view**. All of it is one step: **History → Undo** takes it back, and **Redo** applies it again.

## 4. Wire the camera and cast her

Click the tab **Node Graph**. With **Add Node**, add **Prompt**, **Text to image**, **Image to video** and **Set source**.

1. Give the Prompt a text, such as `Mara looks out over the harbour at dusk`.
2. On **Text to image**, set `resolution` to `1080p` for now. On **Image to video**, leave `duration` at `4` and tick **Output Node**.
3. Wire the Prompt's `text` to the `prompt` of both others, the still's `image` to the video's `first_image`, and the Set source's `camera` to the video's `camera`.
4. Select **Set source**. The **Inspector** has the same camera in numbers: **Focal length**, **Sensor**, **Focus distance** and **F-stop** for the whole path, and where it stands and looks at the Set Viewport's time.

## 5. See what becomes of the camera

**The exact path.** Select **Image to video**. The Inspector says **Goes to minimax/h3-max/camera-controls**, **The Endpoint takes the camera's path.** and **Nothing of it is lost.** It costs $0.71 at 1080p, and the clip is a little longer, as this Endpoint makes only some lengths. Don't run it at that size.

*An extra, for $0.23:* set the video's `resolution` to `480p` and click **Run**. It starts at once: the still is made from words, so none of your media leaves the machine. Watch the Take beside the **Lens** view: both go in for three seconds and then turn right. Set `resolution` back to `auto`.

**In words.** Now cast her:

1. On **Image to video**, click **Add a Character** and choose **Mara**. The video now goes to `kling/v4/flash/reference-to-video`, for $0.38. **Ruled out: … Endpoints** says of `minimax/h3-max/camera-controls` that it doesn't take Characters.
2. The Inspector says **The Endpoint takes the camera in words.** and **Lost: exact amounts and timing**.
3. Set `camera_fit` to `exact`. The graph no longer compiles, and the Inspector says why for each Endpoint: one doesn't take Characters, the other loses exact amounts and timing. Set it back to `any`.
4. Add Mara to **Text to image** too. It doesn't compile at `1080p`: the one Endpoint for stills that takes her offers only 1920p and 2160p. Set `resolution` to `auto`. The still goes to `fal-ai/bytedance/seedream/v4.5/edit`, for $0.04.

**Sent: …** under her name lists the photos each Endpoint gets, in order. One without room for all of them gets the first ones, and the rest are listed as left out.

## 6. Run it, and see whether she held

Click **Run**. The dialog lists all it needs, once: **Send my media to** each of the two Endpoints, with what fal keeps of it. The new cost is $0.416, which is below the amount above which the project asks. Tick both and click **Run for $0.416**.

When the Take is there, the **Inspector** says under it **Looking at the faces…**. That starts by itself, as you have the face Models since step 3, runs on your machine and sends nothing. Then it says of Mara one of these:

- **holds**, **unsure** or **drifted**: click it, and the **Preview Viewport** goes to the moment where she looks least like herself.
- **not seen**: no Frame shows a face like hers.

After you close the project and open it again, click **Score its Characters** under the Take to see the verdict at once: nothing is looked at a second time.

In the **Characters** panel, delete Mara: it warns that Shot 1 uses her. Click **Keep “Mara”**.

## 7. Follow the layout of a picture

Select **Shot 2**. Import the picture with clear depth and drag it onto the graph.

1. Add a **Depth map**, a **Prompt** such as `The same place as a paper model, soft light`, and a **Text to image**. Set the still's `resolution` to `1080p` and tick **Output Node**.
2. Wire the picture's `media` to the depth map's `media`, the depth map's `depth` to the still's `depth`, and the Prompt's `text` to the still's `prompt`.
3. The still **Goes to fal-ai/z-image/turbo/controlnet**, for $0.01. `depth_strength` says how closely it follows the map; leave it as it is. `fal-ai/z-image/turbo` is ruled out, as it can't make a still by a Control Map of depth.
4. Click **Run**. The dialog asks for the download of the depth Model, if you don't have it yet, and whether to send your media to `fal-ai/z-image/turbo/controlnet`: a depth map is made from your picture. Tick both and run it.

The Take has the picture's layout and the Prompt's look: what was near is near, and at the same place.

Then choose **Offline** in **File → Project Settings…**. Neither Shot compiles, and the Inspector says why: no Endpoint on this machine takes a Character or a Control Map. Nothing is made without them behind your back. Choose **Anywhere** again.

## Run record

**Not run by hand yet.** It takes a fal key and spends money, so it is the project owner's to do, as part of [#213](https://github.com/dhyoprd/creative-studio/issues/213). Tick these off and note the date, the system, the commit and what fal billed:

- [ ] 1: the Set Viewport shows the camera from outside and through the lens.
- [ ] 2: the Dolly and the Pan are in the strip and the picture, a drag is one undo step, and scrubbing is smooth.
- [ ] 3: the suggestion comes by itself after the download, its crops show her face, and accepting it is one undo step.
- [ ] 4 and 5: without Mara the video goes along the exact path. With her the camera is in words, what is lost is named, and `exact` refuses it.
- [ ] 5, extra: the clip goes in and then right, as the Lens view does.
- [ ] 6: one dialog asks for both consents, and the Run costs about $0.42.
- [ ] 6: the still and the video show the person in the photos. The verdict agrees with your own eye, and a click goes to the moment it names.
- [ ] 7: the still follows the picture's layout.
- [ ] 7: offline, both Shots say why they can't be made.
- [ ] The Jobs panel shows about as much as fal billed.
