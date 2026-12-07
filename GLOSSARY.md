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
One continuous virtual-camera take, usually within a Scene; the atomic unit of generation, owning exactly one Node Graph. A Shot outside any Scene is an unplaced Shot.

**Take**:
One generated result of a Shot: a record of the Assets one Run produced and how they were produced. A Shot may have many Takes, of which one is selected.
_Avoid_: render, version, output

**Shot Brief**:
A Shot's structured intent: what happens, its duration, its Characters, its Camera Moves, its dialogue, and the Script excerpt it came from. The Shot's Node Graph is generated from it once and is authoritative afterwards.
_Avoid_: shot description, prompt, intent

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

**Recipe**:
A versioned template that expands a Shot Brief into a Node Graph.
_Avoid_: template, preset, workflow

**Execution DAG**:
The immutable, compiled form of a Node Graph that is scheduled and executed.
_Avoid_: Node Graph (when meaning the compiled form), task graph

**Run**:
One execution of an Execution DAG; a successful Run of a Shot's graph yields one Take.
_Avoid_: job, execution, pipeline

**Job**:
One unit of work a Node or the agent submits to a Provider.
_Avoid_: task, request

**Provider**:
An external or remote service that executes Jobs, such as a cloud generation API or a remote GPU worker.
_Avoid_: backend, vendor

**Stale**:
The state of a Shot whose Node Graph depends on another Shot's selected Take after that selection has changed; a Stale Shot is never regenerated automatically.

### Media

**Asset**:
A durable, content-addressed, user-visible media item in a project, such as an image, video, audio, mesh, splat, or reference.
_Avoid_: file, resource

**Latent**:
A model-space intermediate tied to the model family that can decode it; an evictable cache entry, never an Asset.
_Avoid_: Tensor, embedding (when meaning a latent)

**Frame**:
One decoded image at a single point in time.
_Avoid_: Frame Buffer, Tensor

### Consistency

**Character**:
A named identity, held consistent by reference images and the identity embedding derived from them once it has any.
_Avoid_: Soul, Identity, avatar

**Character Lock**:
The conditioning that holds a Character's identity constant across Shots.
_Avoid_: Soul ID, Identity Lock, identity locking

### Motion

**Motion Reference**:
Source media from which pose, motion, and optical flow are extracted to drive another performance.
_Avoid_: driving video, reference clip

**Motion Transfer**:
Re-performing a Motion Reference's motion with a Character.
_Avoid_: Motion Swap, Genjutsu

### Drafting

**Draft**:
A proposed, unapplied set of changes to a project, which the user applies as a whole or discards.
_Avoid_: proposal, suggestion, preview
