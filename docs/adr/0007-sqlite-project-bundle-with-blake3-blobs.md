# Projects are SQLite-backed bundle folders with BLAKE3 content-addressed blobs

A project is a `<name>.studio/` folder holding a SQLite database (`rusqlite`, bundled) and `blobs/<prefix>/<blake3>` for Asset bytes, so copying the folder moves the whole project. The Node output cache lives separately in a per-user cache directory, is shared across projects, and can be deleted at any time. We chose SQLite over `redb`, which the persistence research had recommended, because a project file is a user document kept for years. SQLite's on-disk format has been stable for decades. `redb` shipped five major versions in sixteen months, and its 5.0 release silently misreads some values written by older versions. SQLite also gives real queries over Takes and Assets. SurrealDB is excluded because it is BSL 1.1 until 2030 and therefore not open source.

## Considered Options

- **redb 5**: pure Rust and permissively licensed, but its major-version churn is a poor fit for long-lived files, and every query would be hand-written over key-value tables.
- **A global blob store shared by all projects**: it dedupes across projects, but projects are no longer portable without an export step.
- **SHA-256 for content addressing**: universally recognised, but several times slower than BLAKE3 when ingesting multi-GB video. SHA-256 is kept only to check downloaded model weights against their publishers' hashes.

## Consequences

- Records use a relational spine (Storyboard, Scene, Shot, Take, Asset, Character, and Take→Asset links). Each Shot's Node Graph is one JSON document using the same serde types as the command API (ADR-0008). Migrations are forward-only and run when a project is opened, and an older app refuses to open a newer project.
- A blob is written durably before its manifest row is committed. Stray blobs left by a crash are swept when the project is opened.
- When nothing references an Asset any longer, it moves to a project trash. Its bytes are freed only by an explicit clean-up or after a user-set age.
