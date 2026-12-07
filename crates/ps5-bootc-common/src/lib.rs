//! What the installer and the payload agree on, over psboot-ps5's PS5 facts.
pub use ps5_platform::*;
pub mod backend;
pub mod filesystem;
pub mod mounts;
pub mod origin;
