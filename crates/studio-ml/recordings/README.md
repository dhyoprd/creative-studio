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
Every call is free, and a recording whose variable isn't set is left alone.

The recorder takes out keys, account ids and signed URLs before it writes
anything. `cargo test -p studio-ml --features test-provider --test recordings`,
which CI runs as part of the workspace's tests, fails if a file here still
holds something shaped like one. Read the diff before you commit it all the
same.
