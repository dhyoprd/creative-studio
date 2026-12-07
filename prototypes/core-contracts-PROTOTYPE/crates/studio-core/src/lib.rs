//! PROTOTYPE studio-core: the kernel (ADR-0001). Depends on no studio-* crate.
//! Throwaway spike for wayfinder ticket #11. Signatures are the point; bodies are stubs.

pub mod api;
pub mod camera;
pub mod dag;
pub mod graph;
pub mod ids;
pub mod media;
pub mod provider;
pub mod registry;
pub mod run;
pub mod tensor;
pub mod time;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Clone)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub fn err<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error(msg.into()))
}
