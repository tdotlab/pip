//! Where Pip keeps its own settings: the Nexus API key and nothing else yet.
//!
//! Key lookup order: `NEXUS_API_KEY` environment variable, then the key file
//! in Pip's config directory (`%APPDATA%\pip\nexus.key` on Windows).

use anyhow::{Context, Result, bail};
use std::fs;
use std::path::PathBuf;

pub fn config_dir() -> Result<PathBuf> {
    if let Ok(dir) = std::env::var("PIP_CONFIG_DIR") {
        return Ok(PathBuf::from(dir));
    }
    if cfg!(windows) {
        let appdata = std::env::var("APPDATA").context("APPDATA is not set")?;
        Ok(PathBuf::from(appdata).join("pip"))
    } else if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        Ok(PathBuf::from(xdg).join("pip"))
    } else {
        let home = std::env::var("HOME").context("HOME is not set")?;
        Ok(PathBuf::from(home).join(".config").join("pip"))
    }
}

pub fn key_file() -> Result<PathBuf> {
    Ok(config_dir()?.join("nexus.key"))
}

/// Where the key came from, for `pipnv auth status`. Never the key itself.
#[derive(Debug, Clone, serde::Serialize)]
pub enum KeySource {
    Env,
    File(PathBuf),
}

pub fn load_key() -> Result<(String, KeySource)> {
    if let Ok(k) = std::env::var("NEXUS_API_KEY") {
        let k = k.trim().to_string();
        if !k.is_empty() {
            return Ok((k, KeySource::Env));
        }
    }
    let path = key_file()?;
    match fs::read_to_string(&path) {
        Ok(k) if !k.trim().is_empty() => Ok((k.trim().to_string(), KeySource::File(path))),
        _ => bail!(
            "no Nexus API key: set NEXUS_API_KEY or run `pipnv auth set` (key from https://www.nexusmods.com/settings/api-keys)"
        ),
    }
}

pub fn save_key(key: &str) -> Result<PathBuf> {
    let key = key.trim();
    if key.is_empty() || key.contains(char::is_whitespace) {
        bail!("that does not look like a Nexus API key");
    }
    let path = key_file()?;
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(&path, key)?;
    Ok(path)
}
