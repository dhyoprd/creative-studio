# M6 desktop demo: build a Location and film it

A tour of what M6 adds to the desktop workspace, with your own fal account: block out a room, bring a mesh and a splat into it, make a lamp from a picture, light it, and have a video made that keeps to the room and the camera. It follows the eight steps of [the M6 spec](https://github.com/dhyoprd/creative-studio/issues/324). All labels below are the ones the workspace shows. `tests/acceptance.rs` checks most of this story without a key, against a stand-in for fal.

## What it costs

About **$0.52**, all at fal, if every step is done once and as written. The estimates come from the catalogue in `crates/studio-ml/src`. With your fal key, the app asks fal once a day what its Models cost now. If the screen shows other amounts than this page, go by the screen.

| Step | Job | Goes to | Costs |
| --- | --- | --- | --- |
| 1, 2, 4, 5, 6 | Shapes, imports, lights, the camera | this machine | nothing |
| 3 | A mesh of one picture | Tripo H3.5 | $0.40 |
| 7 | The Set, rendered | this machine | nothing |
| 7 | Still by a depth map, 1920×1080 | Z-Image Turbo ControlNet | $0.0134784 |
| 7 | Video by a depth map, 4 s at 720p | LTX-2.3 | about $0.11 |
| 8 | Seeing what would be made again | this machine | nothing |
| 8, extra | A still lifted into a mesh | this machine | nothing; a download of 99 MB |

Making the video of step 7 again after the change in step 8 would cost another $0.12. This page doesn't ask for it.

## Prerequisites

- All that [the M3 demo](demo-m3.md#prerequisites) lists, with at least $1.00 of credit at fal.
- **A mesh**, as `.glb` or `.gltf`, such as a scanned chair.
- **A splat**, as `.ply`, `.spz` or `.glb`, such as a capture of a street corner. One with fewer than a million Gaussians keeps the viewport quick.
- **A picture of a lamp**, PNG or JPEG, with the whole lamp from the front before a plain background. It is sent to fal in step 3.
- **A panorama**, a picture twice as wide as high. An `.hdr` or `.exr` lights the room best. It stays on your machine, and what is filmed with it doesn't.

Launch the workspace **without** `--features test-provider`:

```sh
cargo run --release -p studio-app
```

Create a project under **File → New Project…**, with **24 fps** and **Landscape 16:9 (1920×1080)**. **Add Scene**, and **Add Shot** on Scene 1's row twice, for **Shot 1** and **Shot 2**. Set your fal key as in [step 1 of the M3 demo](demo-m3.md#1-paste-the-key). In **File → Project Settings…**, choose **At most** under **Budget** and enter `1.00`.

## 1. Block out a room

Select **Shot 1**, click the **Shot** preset and then the tab **Set Viewport**, beside the Node Graph. Beside the picture is the list of what is in the Set.

1. Under **Changes are for**, choose **Location of “Scene 1”**. What you add from now on is in both Shots.
2. Click **Add to the Location → Simple shape → Floor**. Add another **Floor** for the wall behind: in the Inspector, set its **Tilt** to `90` and its position Z to `-2.5`.
3. Add two of **Box**. Drag one by its handles to where a table could be. Click **Scale** in the corner of the picture and make it wider. Each drag is one step in **History**.
4. Add a **Human figure**, to see how large everything is. What you add from the menu stands where the world begins, so drag the figure and the other box aside.

## 2. Bring in a mesh and a splat

1. Import both files with **Import…** in the **Assets** panel. Each row has a picture of it, and says how large it is and how many triangles or Gaussians it has.
2. Drag the chair from the Assets panel into the picture. It stands on what is under the pointer. Drag the splat in as well, and move it to where a window could be.
3. If one of them stands askew or has the wrong size, select it in the **Assets** panel and set its **Correction** in the Inspector. That holds wherever the Asset is used. Its file stays as it is.

## 3. Make a lamp from a picture

Click the tab **Node Graph**. Import the picture of the lamp and drag it onto the graph. With **Add Node**, add **Image to 3D**, and wire the picture's `media` to its `front`.

1. Select **Image to 3D**. It **Goes to tripo3d/h3.5/image-to-3d**, for $0.40. Under **Ruled out**, the Endpoint for splats says that it makes no mesh. If you have pictures of the lamp from its left, its back or its right, wire them to those inputs: another Endpoint is chosen then, ByteDance's Seed3D for $0.504, as this one takes the front alone.
2. Click **Run**. The dialog asks whether to send your media to that Endpoint. Tick it and run it.
3. Right-click the Node and choose **Keep as Asset**. The mesh is in the **Assets** panel then, with a picture of it.
4. Select it there. Tripo has the front of a thing look to its left, so under **Correction**, click **−90°** beside **About Y**. The picture shows its front then.
5. Return to the **Set Viewport** and drag the mesh onto the box that is the table. Click **Rename** under its row in the list and call it `Lamp`.

Rolling the Node again would make another lamp, and the one in the Set would stay as it is.

## 4. Light it

1. Import the panorama with **Import…** in the **Assets** panel. Click **Add to the Location → Environment**. In the Inspector, choose the panorama in place of **One colour**, and **Turn** it until the light comes from the window.
2. Click **Add to the Location → Spot light**, drag it to above the table, and lower the environment's **Brightness** until the spot is what you see.
3. Select **Shot 2**: it has the same room, light included.

## 5. Change one Shot alone

In **Shot 2**, choose **This Shot** under **Changes are for**.

1. Select the chair and click **Hide here**. It is gone from this Shot, and the list still has its row.
2. Click **Add to this Shot → Simple shape → Cylinder**, for a table that only this Shot has.
3. Select **Shot 1**. The chair is there, and the cylinder isn't.

## 6. Find the picture

In **Shot 1**, click **Lens**. It shows what the camera films, in the shape of the project's Format, with the room in it.

Click **Add Move** and choose **Dolly** and **In**, by `1 m`, from `0 s` for `4 s`. Click **Add**. Scrub along the strip: the table comes nearer, and the chair goes by. Then click the first key on the strip, which takes the playhead back to it, and drag the camera in **Outside** until the lamp is in the picture from the start.

## 7. Film it, and have a video follow

Click the tab **Node Graph**. With **Add Node**, add **Set source**, **Render set**, **Render set still**, **Prompt**, **Text to image** and **Image to video**.

1. Wire the Set source's `set` to both render Nodes. Leave Render set's `duration` at `4` and its `frame_rate` at `24`.
2. Give the Prompt a text such as `A keeper's room in a lighthouse at night, one lamp on a wooden table, oil painting`. Wire its `text` to the `prompt` of the still and of the video.
3. Wire Render set still's `depth` to the still's `depth`, and the still's `image` to the video's `first_image`. Wire Render set's `depth` to the video's `depth`.
4. Set the still's `resolution` to `1080p` and the video's to `720p`. Leave its `duration` at `4`, and tick **Output Node** on it.
5. Click **Run**. It costs about $0.12. The dialog asks whether to send your media to both Endpoints: what they get shows your chair and your splat. Tick both and run it.

Play the Take beside the **Lens** view: the table, the chair and the lamp are where you put them, and the camera goes in as it does there. Select **Render set** to see its passes in the Inspector.

## 8. Move the lamp

1. Return to the **Set Viewport**. Choose **Location of “Scene 1”** under **Changes are for**, and drag the lamp to the other end of the table. Both Shots have it there.
2. Click the tab **Node Graph**. The new cost is about $0.12 again: both render Nodes, the still and the video would be made anew. The lamp's own Node is cached, as it doesn't look at the Set.
3. Nothing is made by itself. Choose **History → Undo**: the lamp is back, and all of it is cached.

*An extra, for no money:* lift a still into a mesh. Add a Shot under **Unplaced**, so that nothing else stands in its Set, and in its graph add any picture with clear depth, a **Depth map** and a **Depth to mesh**. Wire the picture's `media` to the depth map's `media` and to the mesh's `image`, and the map's `depth` to its `depth`. The Inspector says which lens it goes by now. Run it: the dialog asks for the download the first time. Right-click **Depth to mesh**, choose **Keep as Asset**, and add the mesh to the Shot in the **Set Viewport**. Click **Place at the camera**: in **Lens** you see the picture again. Move the camera a little to the side, and what is near moves before what is far.

## Run record

**Not run by hand yet.** It takes a fal key and spends money, so it is the project owner's to do, as part of [#348](https://github.com/dhyoprd/creative-studio/issues/348). Tick these off and note the date, the system, the commit and what fal billed:

- [ ] 1: every shape stands where it was put, and each drag is one undo step.
- [ ] 2: the mesh and the splat stand upright, with the size that they have.
- [ ] 3: the Run costs about $0.40 and asks once. The lamp looks like the picture, and once it is corrected its front is at the front.
- [ ] 4: the panorama lights the room from where its light is, and the spot lights the table.
- [ ] 5: Shot 1 doesn't notice what is changed in Shot 2 alone.
- [ ] 6: the viewport stays quick with the whole room in it.
- [ ] 7: the video keeps to the room's layout and the camera's motion. The Set Viewport through the lens and the guide look the same.
- [ ] 8: the new cost says what would be made again, and nothing is made before Run is clicked.
- [ ] 8, extra: the lifted picture is there again through the lens, with no stretched skin between near and far.
- [ ] The Jobs panel shows about as much as fal billed.
