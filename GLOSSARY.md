# Creative Studio

An open-source AI creative studio engine that turns scripts, prompts, and reference media into produced video, audio, and 3D content through editable generation graphs.

## Language

### Narrative structure

**Script**:
The natural-language source text a production starts from.

**Storyboard**:
A project's single planned sequence of Scenes and Shots.
_Avoid_: Scene Graph, shot list

**Scene**:
A narrative unit of the Storyboard set in one continuous place and time, made of one or more Shots.

**Shot**:
One continuous virtual-camera take, usually within a Scene; the atomic unit of generation, owning exactly one Node Graph. A Shot outside any Scene is an unplaced Shot.

**Take**:
One generated result of a Shot: a record of the Assets one Run produced and how they were produced. A Shot may have many Takes, of which one is selected.
_Avoid_: render, version, output

**Set**:
The 3D spatial content a Shot is staged in: meshes, splats, lights, and the virtual camera.
_Avoid_: Scene Graph, 3D scene

### Timeline

**Timeline**:
The editable arrangement of Clips on Tracks over time that becomes the final output.

**Track**:
One lane of the Timeline holding Clips of a single media kind.

**Clip**:
A Take or imported media placed on a Track, with in and out points.
_Avoid_: Shot (when meaning a Timeline placement)

### Graphs

**Node Graph**:
The editable graph of Nodes, owned by one Shot and authored by the user or the agent, that describes how that Shot's media is produced.
_Avoid_: workflow, pipeline, Scene Graph

**Node**:
One operation in a Node Graph.
_Avoid_: operator, step, task

**Execution DAG**:
The immutable, compiled form of a Node Graph that is scheduled and executed.
_Avoid_: Node Graph (when meaning the compiled form), task graph

**Run**:
One execution of an Execution DAG; a successful Run of a Shot's graph yields one Take.
_Avoid_: job, execution, pipeline

**Job**:
One unit of work a Node submits to a Provider.
_Avoid_: task, request

**Provider**:
An external or remote service that executes Jobs, such as a cloud generation API or a remote GPU worker.
_Avoid_: backend, vendor

**Stale**:
The state of a Shot whose Node Graph uses an Asset of another Shot's Take that is no longer that Shot's selected Take; a Stale Shot is never regenerated automatically and stays Stale until the user updates it.

### Media

**Asset**:
A durable, content-addressed, user-visible media item in a project, such as an image, video, audio, mesh, splat, or reference.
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

### Consistency

**Character**:
A named identity defined by reference images and the identity embedding derived from them.
_Avoid_: Soul, Identity, avatar

**Character Lock**:
The conditioning that holds a Character's identity constant across Shots.
_Avoid_: Soul ID, Identity Lock, identity locking

### Motion

**Motion Reference**:
A video whose performance Motion Transfer re-performs; a role any imported video or Take can play, not a separate kind of media.
_Avoid_: driving video, reference clip

**Motion Transfer**:
Re-performing a Motion Reference's motion with a Character.
_Avoid_: Motion Swap, Genjutsu

**Pose Track**:
The body, hand, and face keypoints of each person in each Frame of a video; drawn as a skeleton video, it becomes a pose Control Map.
_Avoid_: skeleton (when meaning the data), pose video, mocap

**Boundary Frame**:
A Frame that a generated video must start or end on, used to loop a Shot or to continue another Shot's Take without a visible cut.
_Avoid_: keyframe, first/last frame lock, Temporal Boundary Lock
