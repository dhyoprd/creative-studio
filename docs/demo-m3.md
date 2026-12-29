# M3 desktop demo: real generation

A tour of the desktop workspace with your own fal account: set a key and the project's rules, make a still and a video from it, quit in between, then work offline. It follows the eight steps of [the M3 spec](https://github.com/dhyoprd/creative-studio/issues/102). All labels below are the ones the workspace shows. `tests/acceptance.rs` checks the same story without a key, against recorded answers.

## What it costs

About **$0.13** at fal, if every step is done once and as written. If you quit in step 5 at the one bad moment it warns of, making the video again can add $0.12, so at most **$0.25**. The estimates come from the catalogue in `crates/studio-ml/src/fal/models.rs`, whose prices were read from fal's pages on 2026-12-24.

With your key, the app asks fal once a day what its Models cost now. If that has changed, the screen shows other amounts than this page: go by the screen. If fal lists more than five times what the app knows, that is taken for a possible mistake, and the dialog asks about it by itself.

| Step | Job | Price | Costs |
| --- | --- | --- | --- |
| 3, 4 | Still, 1920×1080, Z-Image Turbo | $0.005 a megapixel | $0.010368 |
| 3, 4 | Video, 4 s at 720p without sound, Veo 3.1 Lite | $0.03 a second | $0.12 |
| 6 | The same Run again | | nothing |
| 4, 7 | Depth map on this machine | | nothing; a download of 99.2 MB |

Two settings would cost more, and step 3 only looks at them:

| Instead | Goes to | The Run costs |
| --- | --- | --- |
| The video at `auto`, which is 1080p here | Veo 3.1 Lite, at $0.05 a second | $0.210368 |
| **Quality** instead of **Balanced** | Wan 3.0, at $0.10 a second at 720p | $0.410368 |

For the still, fal says how much it billed, and the app takes that. For the video it doesn't, so the Jobs panel shows the estimate, and what you are billed is in your account at fal. The budget of $0.50 set in step 2 is the most that the project's estimates can come to.

## Prerequisites

- **Built FFmpeg** at `third_party/ffmpeg/dist` (run `third_party/ffmpeg/fetch.sh`) and **ONNX Runtime** at `third_party/onnxruntime/dist` (run `third_party/onnxruntime/fetch.sh`).
- **A desktop display** with a GPU adapter that eframe/wgpu can present to.
- **A fal account** with at least $0.50 of credit, and an API key from its dashboard.
- **An internet connection**, up to the last part of step 7.
- **A picture** of your own, PNG or JPEG. With the steps as written it stays on your machine.

Launch the workspace **without** `--features test-provider`. The test Provider's free Endpoints would otherwise compete with the real ones.

```sh
cargo run --release -p studio-app
```

Create a project as in [the M2 demo](demo-m2.md): **File → New Project…**, a name, a folder, **24 fps** and **Landscape 16:9 (1920×1080)**. Then **Add Scene**, and **Add Shot** on Scene 1's row twice, for **Shot 1** and **Shot 2**.

## 1. Paste the key

Choose **File → Settings…** (**Ctrl/Cmd+,**). The **Settings** window opens on **Providers**, where **fal** reads **No key is set.** So does **ElevenLabs**, which this demo doesn't use.

1. Paste the key into the field **Paste a new key**. It shows dots.
2. Click **Save**. The page reads **A key is set, in your system's credential store** and names no part of the key. The field is empty again. The system may ask whether Creative Studio may use its credential store.
3. Click **Check**. It reads **Accepted: fal accepts this key. That says nothing about your credit there.** The check costs nothing.

The key is in the macOS Keychain, the Windows Credential Manager or the Linux Secret Service, under `creative-studio`. It is in no file of the project.

## 2. Set the project's rules

Choose **File → Project Settings…**. The page **Routing Policy** has all of them:

- **What to favour**: **Balanced** is chosen. **Quality**, **Economy** and **Local** say beside them what they do.
- **Where Jobs may run**: leave it at **Anywhere**. **Local only** and **Offline** come in step 7.
- **Providers**: choose **Only these Providers** and leave everything ticked, to see the list.
- **Rights**: tick **Only for commercial use**. Nothing in this demo is ruled out by it.
- **Per-Job cap**: leave it at **No limit**.
- **Budget**: choose **At most** and enter `0.50`. Below it are **Billed so far: $0.00**, **Estimated on top of that: $0.00** and what is left.
- **Ask first**: replace `1.00` after **Above $** with `0.10`, so that step 4 asks.

Close the window. Each change is one undo step in **History**.

## 3. Wire the graph and read what Routing chose

Click the **Shot** preset and select **Shot 1**.

1. With **Add Node**, add **Prompt**, **Text to image** and **Image to video**.
2. Give the Prompt a text, such as `A lighthouse at dusk, waves against the rocks`.
3. On **Text to image**, set `resolution` to `1080p`. At that size only fal's Z-Image Turbo makes it, on any machine: one that can run the Model itself (step 7) makes at most 720p. On **Image to video**, set `resolution` to `720p`, leave `duration` at `4`, and tick **Output Node**.
4. Wire the Prompt's `text` to the `prompt` of both others, and the still's `image` to the video's `first_image`.

The Node Graph's toolbar reads **Estimated cost $0.13** and **New cost $0.13**. Each generation Node names its Endpoint and its cost. Select one, and the Inspector's **Routing** section says more:

- **Text to image**: **Goes to fal-ai/z-image/turbo**, **Its Job costs $0.01**, and a line that starts with **Why:**.
- **Image to video**: **Goes to fal-ai/veo3.1/lite/image-to-video**, **Its Job costs $0.12**, and again why.
- **Ruled out: … Endpoints** gives the reason for each. For the still, `fal-ai/bytedance/seedream/v4.5/text-to-image` doesn't offer 1080p, only 1920p and 2160p.

See how the choice follows the rules, without a click on **Run**:

1. Set the video's `resolution` to `auto` for a moment. Its cost goes to $0.20, as this project's Format is 1080 high. Set it back to `720p`.
2. In **File → Project Settings…**, choose **Quality**. The video now goes to `alibaba/wan-3.0/image-to-video` for $0.40, and the toolbar reads **Estimated cost $0.41**. The still stays where it is, as nothing better makes that size.
3. Choose **History → Undo**. The video goes to Veo 3.1 Lite again, for $0.12.

## 4. Run, and see what it asks first

**First, a list to refuse.** Import your picture with **Import…** in the **Assets** panel, select **Shot 2** and drag the picture onto its graph. Add a **Prompt** with a text, an **Image to video** at `720p` and a **Depth map**. Wire the picture's `media` to `first_image` and to the depth map's `media`, and the Prompt to `prompt`. Click **Run**.

One dialog, **Run “Shot 2”?**, lists all it needs, and says that until then nothing runs and nothing is spent:

- **New cost: $0.12**, that this is above $0.10, and what is left of the budget.
- **Pay more than $0.10**
- **Send my media to fal-ai/veo3.1/lite/image-to-video**, as your picture would go there for the first time, with what fal keeps and for how long.
- **Download … for local/depth-anything-v2-small**, with the host, the licence (Apache-2.0) and the files.

Click **Don't run**. Nothing started, nothing was sent and nothing was spent: the **Jobs** panel is still empty.

**Then the Run to accept.** Select **Shot 1** and click **Run**. The dialog, **Run “Shot 1”?**, asks for one thing, **Pay more than $0.10**: the still is made from words alone, so none of your media leaves the machine. Tick it and click **Run for $0.130368**.

## 5. Watch it, quit, and come back

Each Node on the canvas says what its Job is doing: **Submitted**, **Queued**, **Running** and **Saving**. fal doesn't say how far a Job is, so there is no percentage. The still ends as **Executed**, and the video's Job starts. The **Jobs** panel, a tab beside the Timeline, has a row for each: its state, Shot, Endpoint, age and cost.

Wait until **Image to video** reads **Queued** or **Running**, then **quit Creative Studio**. The video goes on at fal.

Start it again and open the project under **File → Open Recent**. The Jobs panel shows the video's Job **In progress**, then **Succeeded**: it is the same row, and there is no second one. Nothing was submitted again.

If the row says **Unknown**, you quit before fal had answered the submission. Nobody can tell then whether it ran, and the next Run asks before it pays again (**Run Image to video again, which may cost twice**). Running it again adds up to $0.12.

## 6. Get the Take, and run it again for free

Select **Shot 1**. The toolbar reads **Estimated cost $0.13** and **New cost $0.00**, and both generation Nodes read `cached`.

1. Click **Run**. There is no dialog. Both Nodes read **Cache hit (disk)**, the status is **Run succeeded**, and the Inspector lists **Take 1** as **Selected**. It plays in the **Preview Viewport**.
2. Click **Run** once more. It is free again, and the Jobs panel still has two rows.

## 7. Work offline

**A depth map, on any machine.** Select **Shot 2** and delete its **Image to video** Node. Tick **Output Node** on **Depth map**.

1. In **File → Project Settings…**, choose **Offline** under **Where Jobs may run**. The depth map no longer compiles, and the Inspector says why: its weights are not downloaded, and the project is offline.
2. In **File → Settings…**, open **Models** and click **Download** at `local/depth-anything-v2-small`. It reads **Downloading**, **Verifying**, and then **Downloaded, and verified: every file is the one it should be.** This is 99.2 MB from Hugging Face, once for all projects.
3. **Turn the network off.**
4. Back in Shot 2, the depth map **Goes to local/depth-anything-v2-small** and costs nothing. Click **Run**. After a few seconds the Shot has a Take, a grey picture in which what is nearest is white, and it shows in the Preview Viewport.
5. Select **Shot 1**: its Nodes no longer compile offline, as they go to fal. Its Take still plays.

**A still with Z-Image-Turbo, on your own GPU.** Turn the network on again and add **Shot 3**, with a **Prompt** that feeds a **Text to image**. Set its `resolution` to `720p` and tick **Output Node**. There are three builds of the Model, and Routing takes the largest that your GPU has room for:

| Build | Download | Needs on Metal | Needs on CUDA |
| --- | --- | --- | --- |
| `local/z-image-turbo-bf16` | 32.8 GB | 15.0 GiB | 16.4 GiB |
| `local/z-image-turbo-q8_0` | 11.0 GB | 9.9 GiB | 9.2 GiB |
| `local/z-image-turbo-q4_k` | 6.5 GB | 7.4 GiB | 6.6 GiB |

macOS lets the GPU of a Mac with 16 GB use 11.8 GiB, so that one gets `q8_0`. The figures for CUDA are reckoned, not measured. For an NVIDIA GPU, which has to be of the RTX 30 series or newer, add `--features studio-ml/cuda` to the launch command.

- *A GPU that is too small for all three.* The Node doesn't compile, and the Inspector says what each build needs and what this machine has. That is all there is to see.
- *One that is large enough.* In **File → Project Settings…**, choose **Local only**. The Node now names the build it **Goes to**. Under **File → Settings…**, **Models**, download that one. Choose **Offline** again, turn the network off and click **Run**. The Preview Viewport shows the picture come along every other step, and the Shot gets its Take. It costs nothing, and takes about five minutes on an M4 with 16 GB, as measured with `q8_0`. Nobody has run it on an NVIDIA GPU yet; that is [#181](https://github.com/dhyoprd/creative-studio/issues/181).

Turn the network on again if it is off, and choose **Anywhere**.

## 8. See what it all cost

Open the **Jobs** panel. At the top it reads **Spent $0.13 of a budget of $0.50**, and below that how much of it Providers reported ($0.01) and how much is estimated ($0.12). There are three rows, newest first (four with a still of your own GPU):

- the depth map: **Succeeded**, **Free**
- the video: **Succeeded**, **$0.12 estimated**
- the still: **Succeeded**, **$0.01 reported** (or **estimated**, if fal didn't say)

**Go to Shot** on a row selects its Shot. **File → Project Settings…** shows the same amounts under **Budget**. Compare them with the usage page of your account at fal.

To take the key away again, click **Clear** in **File → Settings…**, and **Clear** once more.

## Run record

**Not run by hand yet.** It takes a fal key and spends money, so it is the project owner's to do. Tick these off and note the date, the system, the commit and what fal billed:

- [ ] 1: **Save** and **Check** accept the key, and it is never shown.
- [ ] 2: the Routing Policy keeps the budget of $0.50 and asks above $0.10.
- [ ] 3: both Nodes name their Endpoint, the reason and the cost; the total is $0.13. **Quality** sends the video elsewhere, and **Undo** brings it back.
- [ ] 4: the dialog for Shot 2 lists cost, media and download together, and **Don't run** starts nothing. The one for Shot 1 asks for the cost alone.
- [ ] 5: after quitting and reopening, the same Job goes on to **Succeeded**, and fal's dashboard has one request for it.
- [ ] 6: Shot 1 gets its Take from the cache, and another Run is free.
- [ ] 7: with the network off, the depth map becomes a Take.
- [ ] 7: with the network off, Z-Image-Turbo makes a still on the local GPU, or is ruled out with the memory it needs.
- [ ] 8: the Jobs panel shows $0.13 of $0.50, and fal billed about as much.
