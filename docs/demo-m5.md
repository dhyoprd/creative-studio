# M5 desktop demo: give the film its sound

A tour of what M5 adds to the desktop workspace, with your own fal and ElevenLabs accounts: hear a song on the Timeline, give a Character a Voice, have her say a line with lips that follow it, add a Narration and music, and Export all of it with sound. It follows the seven steps of [the M5 spec](https://github.com/dhyoprd/creative-studio/issues/244). All labels below are the ones the workspace shows. `tests/acceptance.rs` checks most of this story without a key, against a stand-in for both Providers.

## What it costs

About **$0.41**, if every step is done once and as written: $0.33 at fal and $0.08 at ElevenLabs. Doing the Narration again adds a cent or two. Another line for Mara adds about $0.20, as her lips are moved anew. The estimates come from the catalogue in `crates/studio-ml/src`. With your fal key, the app asks fal once a day what its Models cost now. If the screen shows other amounts than this page, go by the screen.

| Step | Job | Goes to | Costs |
| --- | --- | --- | --- |
| 3 | Still, 1920×1080 | Z-Image Turbo, at fal | $0.010368 |
| 3 | Video, 4 s at 720p | Veo 3.1 Lite, at fal | $0.12 |
| 3 | A line of 39 letters | Eleven v4 Turbo, at ElevenLabs | $0.0039 |
| 3 | Lips moved to it, 4 s | lipsync-2, at fal | $0.20 |
| 4 | Narration of 145 letters | Eleven v4 Turbo, at ElevenLabs | $0.0145 |
| 7 | Music, 20 s | Music v2.5, at ElevenLabs | $0.06 |
| 2, extra | A clone of a voice | Instant Voice Cloning, at ElevenLabs | nothing, but a place in your plan |

What ElevenLabs bills is taken from your plan's credits. The estimate is for the dearest credits there are, those of the Starter plan.

## Prerequisites

- All that [the M3 demo](demo-m3.md#prerequisites) lists, with at least $1.00 of credit at fal.
- **An ElevenLabs account** and an API key from its dashboard. Step 7 and the extra in step 2 need the Starter plan or a higher one, as the Free one has no clones, and no music for other programs. A limited key has to be allowed to use text to speech and music, and to read voices and the user. For the extra it also has to be allowed to write voices.
- **Speakers or headphones.**
- **A song**, as any file with sound, of 15 seconds or more. It stays on your machine.
- **Two pictures**, PNG or JPEG, for the Shots that nobody speaks in. They stay on your machine too.
- For the extra in step 2, **a recording of somebody speaking**, from 10 seconds to two minutes, without music or noise. Take yourself, or somebody who agrees to be cloned.

Launch the workspace **without** `--features test-provider`:

```sh
cargo run --release -p studio-app
```

Create a project under **File → New Project…**, with **24 fps** and **Landscape 16:9 (1920×1080)**. **Add Scene**, and **Add Shot** on Scene 1's row three times, for **Shot 1** to **Shot 3**. In **File → Settings…**, set the keys of **fal** and **ElevenLabs** as in [step 1 of the M3 demo](demo-m3.md#1-paste-the-key). In **File → Project Settings…**, choose **At most** under **Budget** and enter `1.00`.

## 1. Hear a song and fade it in

1. Import the song with **Import…** in the **Assets** panel. Its row says how long it is, and its rate. Click **Play** there: it is heard, and the **Preview Viewport** shows its waveform. The listening volume, beside what plays, is yours alone and changes no project and no Export.
2. Click the **Edit** preset, and on the Timeline choose **Add audio Track → Stereo**. Drag the song from the Assets panel onto the Track. Its waveform is in the Clip.
3. Select the Clip and drag the handle at its upper left corner to the right, for a **Fade in** of about two seconds. Play the Timeline with **Space**. The Inspector shows the same fade as a number, beside **Gain**.
4. Choose **History → Undo**: the whole drag is one step. **Redo** it, and then remove the Clip with **Remove Clip** in its menu, as music comes in step 7.

## 2. Give Mara a Voice

Click the **Shot** preset and the tab **Characters**. Add a Character called `Mara`, and under **Voices** a Voice called `Mara`.

1. Click **Choose a ready-made voice…** at the Voice. ElevenLabs' voices are listed with what each is like. **Hear** a few: a sample costs nothing. Click **Use** at the one that suits her, and **Close the list**. The Voice says **Ready-made, of elevenlabs**.
2. At the Character Mara, choose her **Voice**. The Voice then reads **The Voice of Mara**.

*An extra, for no money:* import the recording and drag it onto the Voice. Click it to use only a part of it, **From** and **To**. Then click **Clone at elevenlabs…**. The dialog says what is sent and what becomes of it there, and asks for two things: **Send my media to …**, and **I may use the voice of Mara**. Tick both and click **Clone**. The Voice then says **Cloned**, and is what she speaks with. To go back to the ready-made one, click **Don't use** at the clone. **Use** there brings the clone back. When you are done with the demo, **Delete from account…** takes the clone out of your account.

## 3. Have her say a line

Select **Shot 1** and the tab **Node Graph**. With **Add Node**, add two **Prompt** Nodes, **Text to image**, **Image to video**, **Text to speech** and **Lip sync**.

1. Give the first Prompt `Mara, a lighthouse keeper of sixty, looks into the camera on a quay at dusk, close-up`, and wire its `text` to the `prompt` of the still and of the video, and the still's `image` to the video's `first_image`. Set the still's `resolution` to `1080p` and the video's to `720p`. Leave its `duration` at `4`.
2. Give the second Prompt `Who lit the lamp? Nobody has for years.`, and wire its `text` to the `text` of **Text to speech**. Select that Node, and choose **Mara** for its `voice`. The Inspector says in which voice of ElevenLabs she is heard.
3. Wire the video's `video` and the speech's `audio` to the **Lip sync** Node, and tick **Output Node** on that. It **Goes to fal-ai/sync-lipsync/v2**, for $0.20. `v3` is better and costs $0.53: the **Endpoint** menu there has it.
4. Click **Run**. It costs $0.33. Nothing is asked, as all of it is made from words and none of your media leaves the machine.

Play the Take: her lips follow the line, and it is heard with the picture. Under the Take, the Inspector has its **Usage terms**.

Then give the two other Shots something to show: drag a picture onto the graph of **Shot 2**, tick **Output Node** on it and click **Run**, and do the same with the other one for **Shot 3**. That costs nothing.

## 4. Write the Narration

Click the tab **Cues**, beside the Storyboard, and **Add Cue**. Rename it to `Narration`.

1. Click **Shots** on its row, and tick all three Shots of Scene 1. The row reads **Anchored to “Shot 1”, “Shot 2”, “Shot 3”**.
2. Select the Cue. Its Node Graph is empty, and it has no Set. Add a **Prompt** with this text, and a **Text to speech** that it feeds:

   > The lamp on the point had been dark since the war. Nobody went up there any more, and nobody asked why. Then, one evening in October, it was lit.
3. Under **Voices** in the Characters panel, add a second Voice called `Narrator` and give it another ready-made voice. Choose **Narrator (Voice)** for the Node's `voice`, and tick **Output Node**.
4. Click **Run**, for $0.01. The Cue has a Take. Play it.

## 5. Seed the Timeline

Click the **Edit** preset and **Seed Timeline**.

- The three Shots are on the video Track, end to end: 4, 5 and 5 seconds.
- Shot 1 has its sound on an audio Track, linked with it. Drag its picture past the end of Shot 3, and the sound goes along. Undo that.
- The Narration starts where Shot 1 does, on an audio Track of its own.

## 6. See whether it fits

The Shots last 14 seconds, and the Narration about ten. Its Clip and its row in **Cues** both say **Too short by …**. Select the Clip: a line on the Timeline says where **“Shot 3” ends**.

Nothing is changed for you. Decide what gives way: drag the end of Shot 3 to the left until the mark is gone. Or select the Cue, add a sentence to its text and Run it again. The new Take is selected and no Clip has moved, so the mark now also says how much at the end is not heard. Drag the end of the Narration's Clip to the right until it is.

## 7. Add music, mix it and Export

1. In **Cues**, add one called `Music`, and anchor it to the three Shots. Give it a **Prompt** such as `Slow solo cello, sparse, at dusk`, which feeds a **Text to music** Node with a `duration` of `20`. Tick **Output Node** and click **Run**, for $0.06.
2. Click **Seed Timeline** again. Only the music is placed, from the start of Shot 1. Drag its end to where Shot 3 ends.
3. Select its Clip, set its **Gain** to `-12` and give it a **Fade out** of two seconds. The Narration is clear above it now. Play the whole cut and watch the level above the Timeline: it should never say **Over**.
4. Click **Export…**, choose a path and **Start Export**. Open the file in an ordinary player: it looks and sounds as the Timeline does.

## Run record

**Not run by hand yet.** It takes two keys and spends money, so it is the project owner's to do, as part of [#284](https://github.com/dhyoprd/creative-studio/issues/284). Tick these off and note the date, the system, the commit and what both Providers billed:

- [ ] 1: the song is heard and its waveform is in the Clip. The fade is heard, and is one undo step.
- [ ] 2: the ready-made voices are listed and heard, and the chosen one is the Voice of Mara.
- [ ] 2, extra: the dialog asks for both consents. The clone sounds like the recording, and is gone from the account once it is deleted.
- [ ] 3: the Run costs about $0.33 and asks nothing. Her lips fit the words, and picture and sound are not shifted.
- [ ] 4: the Narration is heard as it is written.
- [ ] 5: the pictures, the linked sound and the Narration are where this page says.
- [ ] 6: the mark agrees with what you hear, and no Clip moves by itself.
- [ ] 7: playback stays in sync to the end, the mix has no clicks, and the Export sounds the same.
- [ ] The Jobs panel shows about as much as fal and ElevenLabs billed.
