//! The checked-in wire schema matches the serde types (ADR-0008). A change to
//! the API types fails this test until the schema is regenerated and the
//! diff reviewed:
//!
//!     STUDIO_UPDATE_SCHEMA=1 cargo test -p studio-core --test schema

use std::path::Path;

const SCHEMA: &str = "schema/command-api.schema.json";

#[test]
fn the_checked_in_json_schema_matches_the_serde_types() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(SCHEMA);
    let generated = serde_json::to_string_pretty(&studio_core::api::json_schema()).unwrap() + "\n";

    if std::env::var_os("STUDIO_UPDATE_SCHEMA").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &generated).unwrap();
        return;
    }

    let checked_in = std::fs::read_to_string(&path)
        .unwrap_or_default()
        // A Windows checkout may have converted line endings.
        .replace("\r\n", "\n");
    assert!(
        checked_in == generated,
        "{SCHEMA} is out of date with studio-core's serde types. Regenerate it with \
         `STUDIO_UPDATE_SCHEMA=1 cargo test -p studio-core --test schema` and review the diff."
    );
}
