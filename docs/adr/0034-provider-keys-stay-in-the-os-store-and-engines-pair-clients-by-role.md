# Provider Keys stay in the OS credential store, and engines admit clients by Pairing with a Role

Provider Keys are per user and never part of a project. On a desktop they live in the OS credential store (macOS Keychain, Windows Credential Manager, Linux Secret Service) through the `keyring` crate. A headless engine never tries Secret Service, because `keyring` caches a Secret Service failure and has no fallback. It reads keys from environment variables or a user-only (0600) file. Over the command API (ADR-0008), keys are write-only: a client can set a key, clear it, or ask whether one is configured, but can never read it back. Keys are never forwarded to a Remote Worker, which runs only its own local Endpoints (ADR-0005). We rejected an own encrypted vault. Its master password is either asked for at every launch or stored next to the vault, so it adds friction without adding protection over the OS store.

ADR-0008's default stays: the engine binds to localhost and needs a bearer token from a user-only file. Network exposure works by Pairing. `studio-app --headless --listen <addr>` generates a self-signed certificate and prints a pairing string: the address, the certificate's SHA-256 fingerprint, and a one-time code that expires after 10 minutes or at first use. The desktop pins the fingerprint, with no CA involved, and exchanges the code for a long-lived per-client token. The desktop stores that token in its credential store; the engine stores only a hash of it. `--tls-cert/--tls-key` accepts a real certificate instead, and an SSH tunnel to the localhost engine needs no flag at all.

## Considered Options

- **Own encrypted vault (age/argon2)**: rejected, as above.
- **Lending desktop keys to Remote Workers**: rejected. A worker would then hold credentials for accounts it does not own, and ADR-0005 already limits workers to local Endpoints.
- **CA-valid certificates only, or tunnels only**: rejected as the only path. Both stay supported, but onboarding a LAN box or rented GPU pod should not require a domain or a VPN.
- **One full-access token (ADR-0008 as written)**: rejected. A Remote Worker would then expose project editing to every desktop that uses it.
- **Fine-grained per-namespace scopes**: deferred. Two Roles cover v1.

## Consequences

- Every token belongs to one client and has a Role. `full` covers projects, Jobs and content exchange: the local token file, scripts, headless clients. `worker` covers Job submission and content exchange by hash only. Pairing with `--listen` grants `worker` unless `studio-app pair --role full` asks for more, and the UI marks remote clients with the full Role prominently. Tokens are listed and revoked from the CLI and the UI.
- WebSocket upgrades that carry a browser `Origin` are refused unless that origin is allowlisted with `--allow-origin`. The `Host` header must be a loopback name or the `--listen` address, which blocks DNS rebinding. Native clients send no `Origin`.
- Keys and client tokens share one secret-store seam: a core trait that `studio-app` implements per platform and injects (ADR-0018). Provider adapters in `studio-ml` see a key only when they make a call.
- Voice bindings stay account-fingerprinted (ADR-0027). The fingerprint is a hash of the id of the account that the key is for, so that another key for the same account keeps its clones. It contains neither that id nor the key.
