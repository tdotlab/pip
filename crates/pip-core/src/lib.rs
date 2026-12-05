//! Pip core: the deterministic half of Pip.
//!
//! Everything that touches Nexus, archives, Mod Organizer 2 and plugin files
//! lives here. No model calls happen in this crate. An agent (or a person)
//! writes a recipe; this crate resolves, downloads, installs and checks it.

pub mod apply;
pub mod archive;
pub mod config;
pub mod fomod;
pub mod layout;
pub mod lock;
pub mod mo2;
pub mod nexus;
pub mod paths;
pub mod plugins;
pub mod recipe;
pub mod view;

/// Nexus game domain for Fallout: New Vegas.
pub const GAME_DOMAIN: &str = "newvegas";
/// Game short name MO2 writes into meta.ini files for New Vegas.
pub const MO2_GAME_SHORT_NAME: &str = "FalloutNV";
/// Application name sent to Nexus in request headers.
pub const APP_NAME: &str = "Pip";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
