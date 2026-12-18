//! Reader for InstallShield 3 `.Z` archives.
//!
//! The disc stores the main resource file as `GAMEDATA\GOBS\BIG.Z`; the
//! original installer expanded it to `BIG.LAB`. This crate expands it in
//! memory so the game can run straight from the disc image.

pub mod blast;
pub mod zarchive;

pub use zarchive::{ZArchive, ZFile};
