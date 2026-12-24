//! Writes the made-up weights the tests use to a folder, to run other
//! implementations on or to pin after a change:
//!
//! ```sh
//! cargo run -p studio-ml --features test-provider --example fixture_weights -- <folder>
//! ```
//!
//! The tests need no such files: they make the same bytes as they go. The
//! manifests in `src/weights/fixtures.rs` pin the SHA-256 of each, as
//! `shasum -a 256 <folder>/*` prints it.

use std::error::Error;
use std::path::PathBuf;

use studio_ml::weights::fixtures;

fn main() -> Result<(), Box<dyn Error>> {
    let folder = std::env::args_os().nth(1).ok_or("say which folder")?;
    let folder = PathBuf::from(folder);
    std::fs::create_dir_all(&folder)?;
    for file in fixtures::manifests().iter().flat_map(|m| &m.files) {
        let path = folder.join(&file.name);
        std::fs::write(&path, fixtures::bytes(&file.name))?;
        println!("{}", path.display());
    }
    let noise = folder.join("latent_noise.safetensors");
    std::fs::write(&noise, fixtures::latent_noise())?;
    println!("{}", noise.display());
    Ok(())
}
