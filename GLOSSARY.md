# Creative Studio

An open-source AI creative studio engine that turns scripts, prompts, and reference media into produced video, audio, and 3D content through editable generation graphs.

## Language

### Narrative structure

**Script**:
The natural-language source text a production starts from; a project has one.

**Hook Variation**:
An alternative opening of the Script, written to grab attention in its first seconds.
_Avoid_: hook, intro variant

**Storyboard**:
A project's single planned sequence of Scenes and Shots.
_Avoid_: Scene Graph, shot list

**Scene**:
A narrative unit of the Storyboard set in one continuous place and time, made of one or more Shots.

**Shot**:
One continuous virtual-camera take, usually within a Scene; the atomic unit of visual generation, owning exactly one Node Graph. A Shot outside any Scene is an unplaced Shot.

**Take**:
One generated result of a Shot or Cue: a record of the Assets one Run produced and how they were produced. A Shot or Cue may have many Takes, of which one is selected.
_Avoid_: render, version, output

**Shot Brief**:
A Shot's structured intent: what happens, its duration, its Characters, its Camera Moves, its dialogue, for a restyle the media it restyles, and the Script excerpt it came from. The Shot's Node Graph is generated from it once and is authoritative afterwards.
_Avoid_: shot description, prompt, intent

**Dialogue**:
A spoken line a Character delivers within one Shot, on or off screen; it is generated as part of that Shot.
_Avoid_: speech, lines (when meaning voice-over)

**Narration**:
Spoken voice-over that no on-screen performance delivers and that may span several Shots; it is generated as a Cue.
_Avoid_: voice-over, VO, dialogue (when meaning voice-over)

### Sets

**Set**:
The 3D spatial content a Shot is staged in: its Scene's Location, minus anything the Shot hides, plus the Shot's own Set Pieces and lights, and exactly one virtual camera.
_Avoid_: Scene Graph, 3D scene

**Location**:
The 3D content shared by every Shot of one Scene: Set Pieces, lights and an environment, which each Shot's Set inherits. A Location has no camera. An unplaced Shot has no Location.
_Avoid_: environment (when meaning the shared content), stage, backdrop, Scene (when meaning its 3D content)

**Set Piece**:
One mesh or splat Asset positioned, rotated and scaled in a Set or Location.
_Avoid_: prop, instance, object, placement

**Correction**:
What sets a 3D Asset upright and to its size: one rotation and one scale, the same wherever it stands. The bytes of the Asset stay as they are, and each Set Piece has a position, rotation and scale of its own beside it.
_Avoid_: import settings, normalisation, offset

**Environment**:
What surrounds a Location and lights it from all sides: one flat colour, or an image Asset of all directions. It is no Set Item, and a Shot can hide it.
_Avoid_: HDRI, skybox, backdrop; panorama (right for the image itself, not for what surrounds the Location)

**View**:
An image of one thing from one side, that a 3D Asset is made from: its front, left, back or right. Left is the thing's own left, as a person's is, and not the left of the image.
_Avoid_: angle, reference image

**Set Item**:
Anything that a Location or a Set holds and that a Shot can hide if it inherits it: a Set Piece or a light.
_Avoid_: element, object, entity

### Camera

**Camera Path**:
The keyframed motion and lens of a Set's virtual camera over the Shot's duration, in Shot-local time.
_Avoid_: camera track, trajectory, camera animation

**Camera Move**:
A named camera movement (pan, tilt, roll, dolly, truck, pedestal, or zoom) over a span of a Shot; a way to author a Camera Path and the symbolic form of one for Providers that cannot take a full path.
_Avoid_: camera motion, shot type

### Timeline

**Timeline**:
The editable arrangement of Clips on Tracks over time that becomes the final output.

**Track**:
One lane of the Timeline holding Clips of a single media kind.

**Clip**:
A placement of imported media or of a Shot's or a Cue's Take on a Track, with in and out points. A Clip placed from a Shot or a Cue follows its selected Take unless it is pinned to one Take.
_Avoid_: Shot (when meaning a Timeline placement)

**Linked Clips**:
A picture Clip and an audio Clip that are moved, trimmed, pinned and removed together until they are unlinked. Usually the audio is the picture's own sound.
_Avoid_: grouped, synced, attached

**Crossfade**:
The stretch around a cut between two Clips that touch on an audio Track, over which the one flows into the other. It is half before the cut and half after it, and belongs to the later Clip.
_Avoid_: transition, dissolve

**Place**:
When a sound that a Mix Node lays out starts: a time from the start, or a gap after the end of the sound before it, which may be negative.
_Avoid_: offset, delay (when meaning where a sound goes)

**Cue**:
A unit of audio-only generation placed on the Timeline rather than in the Storyboard, such as narration or a music bed spanning several Shots; it owns exactly one Node Graph, and may be anchored to the Shots it goes with.
_Avoid_: audio Shot, soundtrack

**Foley**:
The effects and ambience that go with a video, made from its picture as a sound that is as long. It is a sound alone, apart from any the video has.
_Avoid_: sound effect (one made from a text), soundtrack, SFX

**Lip-sync**:
Moving the lips in a video that exists to a sound. What comes out is that video, as large, as long and at the same rate, with the sound in it.
_Avoid_: dubbing (speech in another language), talking video (one made from an image)

**Talking video**:
A video made from one image and a sound, in which whoever is seen in the image says what is heard. It has the shape of the image and lasts as long as the sound.
_Avoid_: avatar, lip-sync (of a video that exists)

**Cue Brief**:
A narration Cue's structured intent: its Narration text, its Voice, the Shots it is anchored to, and the Script excerpt it came from. The Cue's Node Graph is generated from it once and is authoritative afterwards.
_Avoid_: cue description, prompt

**Edit Rate**:
The Timeline's fixed frame rate, onto which every Clip is conformed whatever its source rate.
_Avoid_: project fps, timebase

**Export**:
Rendering all or part of the Timeline to a deliverable file outside the project; it is not a Run, yields no Take, and its file is not an Asset.
_Avoid_: render, Take (when meaning a deliverable), bounce

**Format**:
A frame shape and size the Timeline is delivered in, such as vertical 9:16 at 1080×1920; a project has one or more, and its primary Format is the one Shots are generated in.
_Avoid_: aspect preset, platform, Format Adapter

**Reframe**:
A Clip's crop window over time for one non-primary Format, choosing which part of the Clip's picture that Format shows.
_Avoid_: auto-crop, pan-and-scan, Format Adapter

### Graphs

**Node Graph**:
The editable graph of Nodes, owned by one Shot or Cue and authored by the user or the agent, that describes how its media is produced.
_Avoid_: workflow, pipeline, Scene Graph

**Node**:
One operation in a Node Graph.
_Avoid_: operator, step, task

**Node editor metadata**:
What a Node carries for the editor alone: its position, whether it is collapsed, and an optional comment. It is stored with the Node and changed through one undoable command, but it never reaches a cache key, the compile result or the estimated cost.
_Avoid_: layout, UI state

**Output Node**:
A Node marked as producing a Shot's or Cue's deliverable media; its outputs become Assets when a Run yields a Take.
_Avoid_: sink, final node

**Recipe**:
A versioned template that expands a Shot Brief or Cue Brief into a Node Graph.
_Avoid_: template, preset, workflow

**Execution DAG**:
The immutable, compiled form of a Node Graph that is scheduled and executed.
_Avoid_: Node Graph (when meaning the compiled form), task graph

**Compile overlay**:
What the Node Graph panel draws from a compile query after each graph change: each Node's routed Endpoint and cost, the Run's total estimated cost, and every reason the graph does not compile, each on the Node it names. It is read from the engine and never stored.
_Avoid_: preview, validation

**Run**:
One execution of all or part of an Execution DAG; only a successful Run that completes the Shot's or Cue's Output Nodes yields a Take.
_Avoid_: job, execution, pipeline, preview (when meaning a partial Run)

**Job**:
One unit of work a Node, an Analysis or the agent submits to a Provider.
_Avoid_: task, request

**Analysis**:
A question a client asks of media outside any Run, such as which references of a Character show a face; its Jobs run on this machine, and it changes no project data.
_Avoid_: scan, check, Run

**Drift**:
How far the faces in a Take or an Asset are from those in a Character's references; an Analysis scores it on request, and nothing is selected or rejected because of it.
_Avoid_: identity score, consistency check

**Provider**:
Anything that executes Jobs: a cloud generation API, a Remote Worker, or the local machine.
_Avoid_: backend, vendor

**Remote Worker**:
A headless instance of the studio engine on another machine, used as a Provider.
_Avoid_: GPU node, render farm

**Capability**:
A kind of generation or analysis a Node asks for, such as text-to-video, image-to-3D, or text-to-speech, independent of which Model fulfils it.
_Avoid_: task type, feature

**Model**:
A specific generative or analytic model, such as Wan 2.2 or FLUX.2-klein-4B, offering one or more Capabilities.
_Avoid_: checkpoint (when meaning the model itself)

**Endpoint**:
One Model as served by one Provider; the thing a Job is routed to.
_Avoid_: route, deployment

**Routing**:
Choosing, when a Node Graph is compiled, the Endpoint that fulfils each Node's Capability; the choice is pinned into the Execution DAG.
_Avoid_: dispatch, scheduling

**Routing Policy**:
A project's rules that constrain and weigh Routing: which Providers are allowed, whether to stay local or offline, which output rights are acceptable, the budget, and a preset favouring quality, balance, economy, or local execution.
_Avoid_: routing config, routing rules

**Stale**:
The state of a Shot or Cue whose Node Graph uses an Asset of another Shot's or Cue's Take that is no longer that Shot's or Cue's selected Take; nothing Stale is ever regenerated automatically, and it stays Stale until the user updates it.

**Take Input**:
A Node that brings an Asset of another Shot's or Cue's Take into a Node Graph, pinned to the Take it last resolved; it is unpinned until that Shot or Cue has a Take, and only the user re-pins it.
_Avoid_: shot link, live input

### Media

**Asset**:
A durable, content-addressed, user-visible media item in a project, such as an image, vector image, video, audio, mesh, splat, LUT, or reference.
_Avoid_: file, resource

**Latent**:
A model-space intermediate tied to the model family that can decode it; an evictable cache entry, never an Asset.
_Avoid_: Tensor, embedding (when meaning a latent)

**Mask**:
Single-channel soft coverage, aligned Frame for Frame with the media it covers, marking where a change is allowed; a still Mask covers every Frame.
_Avoid_: matte, alpha (when meaning a Mask), selection, Control Map (when meaning a Mask)

**Frame**:
One decoded image at a single point in time.
_Avoid_: Frame Buffer, Tensor

**Preview**:
A provisional, low-fidelity Frame a Run streams before it finishes; ephemeral, never an Asset.
_Avoid_: draft render, proxy

**Proxy**:
A lower-fidelity, fast-to-decode stand-in for an Asset's video that keeps playback real-time; an evictable cache entry, never an Asset, and never used for Export.
_Avoid_: Preview, mezzanine, optimized media

**Waveform**:
The lowest and highest values of a sound over time, for drawing it; an evictable cache entry worked out once for each sound, never an Asset.
_Avoid_: peaks, audio thumbnail

### Consistency

**Character**:
A named identity, held consistent by reference images and the identity embedding derived from them once it has any; it may own a Voice.
_Avoid_: Soul, Identity, avatar

**Voice**:
A named speaking identity, defined by a description or reference audio, that speech is generated in; a Character may own one.
_Avoid_: voice_id, speaker, voice clone

**Voice Binding**:
One Provider's own voice that a Voice is spoken with there, ready-made or cloned; it holds for every Endpoint of that Provider with the same set of voices.
_Avoid_: voice mapping, voice preset

**Clone**:
A voice that a Provider made from the references of a Voice, and keeps in the user's account there. It is of use only with a Provider Key for that account, and stays until the user removes it, here or at the Provider, whatever becomes of the Voice and its binding.
_Avoid_: cloned voice, custom voice

**Word Timings**:
When each word of a text is said in a sound; spoken sound can come with them, and an Alignment Node finds them in any. They are not media, so a Take records them beside the sound they are of.
_Avoid_: captions, subtitles, timestamps, transcript

**Face Embedding**:
The numbers by which one face can be told from others, such as a Character's identity embedding; biometric data, made and kept on this machine only.
_Avoid_: face ID, faceprint, identity vector

**Character Lock**:
The conditioning that holds a Character's identity constant across Shots.
_Avoid_: Soul ID, Identity Lock, identity locking

**Control Map**:
An image or video of depth, pose, or edges derived from source media and used to steer the spatial layout of a generation.
_Avoid_: ControlNet (when meaning the map), hint, condition image, preprocessor output

### Motion

**Motion Reference**:
A video whose performance Motion Transfer re-performs; a role any imported video or Take can play, not a separate kind of media.
_Avoid_: driving video, reference clip

**Motion Transfer**:
Re-performing a Motion Reference's motion with a Character.
_Avoid_: Motion Swap, Genjutsu

**Pose Track**:
The body, hand, and face keypoints of each person in each Frame of an image or video; drawn as a skeleton video, it becomes a pose Control Map.
_Avoid_: skeleton (when meaning the data), pose video, mocap

**Boundary Frame**:
A Frame that a generated video must start or end on, used to loop a Shot or to continue another Shot's Take without a visible cut.
_Avoid_: keyframe, first/last frame lock, Temporal Boundary Lock

### Drafting

**Draft**:
A proposed, unapplied set of changes to a project, which the user applies as a whole or discards.
_Avoid_: proposal, suggestion, preview

### Plugins

**Plugin**:
A third-party package, run in a sandbox, that adds Node types to the studio without recompiling it.
_Avoid_: extension, add-on, mod

**Shader Node**:
A Node whose operation is a GPU shader supplied by a Plugin rather than code that runs in the sandbox.
_Avoid_: shader plugin, post-process (when meaning the Node)

**Permission**:
Access to one host resource outside the studio's own interfaces, such as a network host, that the user grants a Plugin.
_Avoid_: capability, grant (when meaning sandbox access)

### Analytics

**Hook Strength**:
A deterministic, explainable 0–100 rating of how strongly a video's opening seconds grab attention, made of measured signals; never a prediction of retention.
_Avoid_: virality score, retention score, hook score

### Access

**Provider Key**:
A user's secret credential for their own account with a Provider; it belongs to the user, never to a project, and is never handed to another machine.
_Avoid_: API key (when meaning the stored credential), secret, token

**Pairing**:
Admitting a client to a studio engine on another machine by trading a one-time code for that client's own revocable token.
_Avoid_: login, registration, linking

**Role**:
What a paired client may do on an engine: full (projects, Jobs and content) or worker (Jobs and content exchange only).
_Avoid_: scope, permission (Permission is a Plugin grant)
