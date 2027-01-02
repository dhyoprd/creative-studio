# Recorded exchanges with Providers

Tests replay these through the loopback server (`studio_ml::loopback`), so
that no test needs a Provider Key or the internet. Each file is a `Recording`:
where its exchanges come from, and each request with its answer. The server
fails a test that makes a request no recording matches.

`source.kind` is `recorded` for exchanges with a real Provider. It is
`documentation` for ones put together from the Provider's own documentation,
with the pages they come from. Those stand in until somebody with keys records
the real ones:

```sh
FAL_KEY=... ELEVENLABS_API_KEY=... ELEVENLABS_RESTRICTED_KEY=... \
  cargo run -p studio-app --example record_exchanges
```

`ELEVENLABS_RESTRICTED_KEY` is an ElevenLabs key without the User permission.
Every call of that command is free, and a recording whose variable isn't set
is left alone.

The stills, videos and maps on fal cost money, so they are recorded only with
`--paid`. It makes the least that shows how it goes, and first says what that
costs at most: $0.195 in all.

- Three stills of 256 by 256 pixels, $0.005 each.
- One second of video at 480p from text, $0.02.
- Four seconds of video at 720p from a picture, $0.12. The picture is
  `crates/studio-app/tests/fixtures/lighthouse.png`, which was drawn for this.
  It is uploaded to fal, where anyone with the link can open it for 24 hours.
- The depth map of one second of video, $0.04. The video is
  `crates/studio-media/tests/fixtures/counter-vp9.webm`, plain greys that
  `make.sh` beside it makes. A copy of it is uploaded in the same way. The
  recording says so in place of its bytes (`encoded`), as another machine's
  encoder may make other ones.

Half a second of sound on ElevenLabs is recorded with the same flag. It costs
$0.008 at most: that is a whole second on the Starter plan, whose credits are
the dearest, as no page says how a part of a second is billed. `character-cost`
in the recording says how many credits it was. The key needs the permission for
sound effects.

```sh
FAL_KEY=... ELEVENLABS_API_KEY=... \
  cargo run -p studio-app --example record_exchanges -- --paid
```

Without one of the keys, what is made there is left alone.

Four Endpoints on fal have no recording here, as they answer like the others.
To see that they work and what they cost, each makes one thing with
`--rest <folder>`, for $0.36 at most in all: a still on Seedream ($0.04), four
seconds of video from text on Veo ($0.12), and two seconds on Wan from text and
two from the picture ($0.10 each). The exchanges are written to that folder,
which should be outside the repository.

```sh
FAL_KEY=... cargo run -p studio-app --example record_exchanges -- --rest <folder>
```

`fal/still_cancelled` needs a request that is cancelled while it still waits,
and `fal/still_cancelled_running` one that is cancelled while it runs. fal may
be too quick for either. Then the command says so and leaves the recording as
it is, and the still has been paid for.

`fal/still_others`, `fal/still_failed`, `fal/videos_more`,
`fal/animations_more`, `fal/maps_more` and `elevenlabs/sounds_more` are always
put together from the documentation: they are more Jobs of the same kinds, and
refusals nobody should have to provoke. So are ElevenLabs' recordings of
speech, of ready-made voices, of cloning, of forced alignment and of music, and
fal's of speech, music, foley and 3D media. The box and the splat of four
Gaussians in those are made up. The videos in recordings of that kind
are stand-ins of one colour and 160 by 90 pixels, whatever size the request asks
for. The depth maps there are of a made-up slope, with as many Frames as their
videos.

A form that was sent is held as its fields. Of a file in it there is only that
it was one (`encoded`), as what is uploaded is the user's.

Every sound here is a plain tone, in a real recording too: ElevenLabs' terms
don't let anyone share a sound effect by itself.

The recorder takes out keys, account ids and signed URLs before it writes
anything. `cargo test -p studio-ml --features test-provider --test recordings`,
which CI runs as part of the workspace's tests, fails if a file here still
holds something shaped like one. Read the diff before you commit it all the
same.
