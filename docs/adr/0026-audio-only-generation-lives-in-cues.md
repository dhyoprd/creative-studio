# Audio that spans Shots is generated in Cues; Dialogue stays inside its Shot

Every generation is a Run of a Node Graph, and until now only a Shot owned one. Narration or a music bed that runs across five Shots has no Shot to belong to, and short-form work leans heavily on narration. So a **Cue** is a second unit of generation: audio only, placed on the Timeline rather than in the Storyboard, owning exactly one Node Graph with its own Runs and Takes. The Script's spoken lines split in two. **Dialogue** is delivered by a Character within one Shot, on or off screen, and is generated inside that Shot's graph, so its audio Asset sits in the same Take as the picture it is lip-synced to. **Narration** is voice-over that no performance delivers. The agent drafts it as Cues, each carrying a **Cue Brief** (Narration text, Voice, anchored Shots, Script excerpt) that a versioned Cue Recipe compiles into the Cue's graph, as Shot Briefs are compiled under ADR-0021.

## Considered Options

- **Audio-only Shots**: rejected. A Shot is one continuous virtual-camera take, and a Shot with no camera would blur that.
- **Cross-Shot audio is import-only in v1**: rejected. Generated narration and music are core to short-form output.
- **Dialogue in a separate unit that Shots depend on**: rejected. Every lip-synced Shot would carry a cross-unit dependency and go Stale whenever its line was re-rolled.
- **VO-driven timing, with Shot durations derived from the generated Narration**: rejected. Every Shot would wait on TTS and go Stale on every Narration re-roll.

## Consequences

- Take, Run, Node Graph and Stale now apply to Shots and Cues alike. Either may depend on the other's selected Take (foley or music from a Shot's picture, a Shot driven by a Cue), and nothing Stale is regenerated automatically.
- The agent estimates Narration length from word count at the Voice's speaking rate and sizes the anchored Shots' Brief durations to cover it. Once a Cue Take exists, overrun or underrun past the anchored Shots is flagged on the Timeline and never retimed automatically.
- Timeline seeding starts a narration Cue's Clip at its first anchored Shot's Clip. In v1, music and ambience Cues are authored by the user, and Cue Recipes live in `studio-agent` with Shot Recipes. All agent output is still a Draft.
- A Take's audio, whether a Dialogue Asset or the audio stream of a generated video, is placed as its own audio Clip linked to its video Clip. The two move together and can be unlinked. Audio edits are sample-exact in rational time and snap to Edit Rate frames by default. The project runs at 48 kHz with a stereo master, and Tracks are mono or stereo.
- Clip gain, fades and crossfades are Clip properties that `studio-media`'s Track mixer applies in playback and Export. This extends ADR-0015's mixer (gain, mute, pan). Every other audio effect is still a Node.
