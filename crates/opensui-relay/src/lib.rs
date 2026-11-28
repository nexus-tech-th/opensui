//! Zero-knowledge OpenSUI relay server library.
//!
//! The relay routes opaque binary frames and sealed ciphertext only. It has no account
//! authority, never mints credentials, and never inspects application plaintext.

pub mod config;
pub mod control;
pub mod error;
pub mod metrics;
pub mod pairing_directory;
pub mod push;
pub mod rate_limit;
pub mod router;
pub mod server;
pub mod ws;

pub use error::{RelayError, RelayResult};
pub use server::{build_app, run_relay_server, RelayServerConfig, RelayState};
