//! Where Pip finds its settings: the Nexus API key and nothing else yet.
//!
//! Key lookup order:
//! 1. `NEXUS_API_KEY` environment variable.
//! 2. Pip's own key file (`%APPDATA%\pip\nexus.key` on Windows), written by
//!    `pipmod auth set`.
//! 3. Mod Organizer 2's Nexus login. MO2 2.5.x keeps the key in Windows
//!    Credential Manager as a generic credential named `ModOrganizer2_APIKEY`,
//!    stored as UTF-16 (see MO2's `settingsutilities.cpp`). So a person who
//!    clicked "Connect to Nexus" in MO2 needs no separate setup for Pip.
//!
//! MO2's development branch is moving to OAuth tokens
//! (`ModOrganizer2_NEXUS_OAUTH_TOKENS`). Pip does not borrow those: refreshing
//! them would act as MO2 and could log MO2 out. If only tokens are there, Pip
//! says so and asks for `pipmod auth set`.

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

/// Where the key came from, for `pipmod auth status`. Never the key itself.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum KeySource {
    Env,
    File(PathBuf),
    /// Mod Organizer 2's stored Nexus login (Windows Credential Manager).
    Mo2,
}

impl KeySource {
    pub fn describe(&self) -> String {
        match self {
            KeySource::Env => "NEXUS_API_KEY".to_string(),
            KeySource::File(p) => p.display().to_string(),
            KeySource::Mo2 => "Mod Organizer 2's Nexus login".to_string(),
        }
    }
}

const MO2_KEY: &str = "ModOrganizer2_APIKEY";
const MO2_OAUTH: &str = "ModOrganizer2_NEXUS_OAUTH_TOKENS";

pub fn load_key() -> Result<(String, KeySource)> {
    let env = std::env::var("NEXUS_API_KEY").ok();
    let path = key_file()?;
    let file = fs::read_to_string(&path).ok().map(|k| (k, path));
    // Only touch the credential store when nothing earlier answered.
    let earlier = nonempty(env.as_deref()).is_some() || file.as_ref().is_some_and(|(k, _)| nonempty(Some(k)).is_some());
    let (mo2_key, mo2_oauth) =
        if earlier { (None, false) } else { (read_credential(MO2_KEY), read_credential(MO2_OAUTH).is_some()) };
    pick_key(env, file, mo2_key, mo2_oauth)
}

fn nonempty(s: Option<&str>) -> Option<String> {
    s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// The lookup order, separated from the environment so it can be tested.
fn pick_key(
    env: Option<String>,
    file: Option<(String, PathBuf)>,
    mo2_key: Option<String>,
    mo2_oauth: bool,
) -> Result<(String, KeySource)> {
    if let Some(k) = nonempty(env.as_deref()) {
        return Ok((k, KeySource::Env));
    }
    if let Some((k, path)) = file
        && let Some(k) = nonempty(Some(&k))
    {
        return Ok((k, KeySource::File(path)));
    }
    if let Some(k) = nonempty(mo2_key.as_deref()) {
        return Ok((k, KeySource::Mo2));
    }
    if mo2_oauth {
        bail!(
            "Mod Organizer 2 is logged in to Nexus with its newer OAuth login, which Pip cannot use yet. \
             Run `pipmod auth set` with a key from https://www.nexusmods.com/settings/api-keys"
        );
    }
    bail!(
        "no Nexus login found: connect to Nexus in Mod Organizer 2 (Settings > Nexus > Connect to Nexus), \
         or run `pipmod auth set` with a key from https://www.nexusmods.com/settings/api-keys"
    )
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

/// MO2 writes the credential blob as UTF-16LE without a terminator.
fn decode_utf16_blob(blob: &[u8]) -> Option<String> {
    if blob.is_empty() || !blob.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = blob.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    let s = String::from_utf16(&units).ok()?;
    nonempty(Some(s.trim_end_matches('\0')))
}

/// Read a generic credential from Windows Credential Manager. `None` when it
/// is missing, unreadable, or not on Windows.
#[cfg(windows)]
fn read_credential(target: &str) -> Option<String> {
    use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW};

    let wide: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: `wide` is NUL-terminated and outlives the call; on success the
    // returned buffer is read once and released with CredFree.
    unsafe {
        if CredReadW(wide.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) == 0 || cred.is_null() {
            return None;
        }
        let c = &*cred;
        let blob = if c.CredentialBlob.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
        };
        CredFree(cred as *const _);
        decode_utf16_blob(&blob)
    }
}

#[cfg(not(windows))]
fn read_credential(_target: &str) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p() -> PathBuf {
        PathBuf::from("nexus.key")
    }

    #[test]
    fn env_beats_everything() {
        let (k, s) = pick_key(Some(" e ".into()), Some(("f".into(), p())), Some("m".into()), true).unwrap();
        assert_eq!((k.as_str(), s), ("e", KeySource::Env));
    }

    #[test]
    fn file_beats_mo2_and_blank_env_is_ignored() {
        let (k, s) = pick_key(Some("  ".into()), Some(("f\n".into(), p())), Some("m".into()), false).unwrap();
        assert_eq!((k.as_str(), s), ("f", KeySource::File(p())));
    }

    #[test]
    fn falls_back_to_mo2() {
        let (k, s) = pick_key(None, Some(("".into(), p())), Some("m".into()), false).unwrap();
        assert_eq!((k.as_str(), s), ("m", KeySource::Mo2));
    }

    #[test]
    fn oauth_only_says_so() {
        let e = pick_key(None, None, None, true).unwrap_err().to_string();
        assert!(e.contains("OAuth"), "{e}");
        let e = pick_key(None, None, None, false).unwrap_err().to_string();
        assert!(e.contains("Connect to Nexus"), "{e}");
    }

    /// Writes a throwaway generic credential the way MO2 does (UTF-16, no
    /// terminator), reads it back through `read_credential`, then deletes it.
    #[cfg(windows)]
    #[test]
    fn reads_credential_written_like_mo2() {
        use windows_sys::Win32::Security::Credentials::{
            CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredWriteW,
        };
        let target = format!("Pip_test_{}", std::process::id());
        let wname: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
        let data: Vec<u16> = "not-a-real-key".encode_utf16().collect();
        // SAFETY: all pointers point into locals that outlive the calls.
        unsafe {
            let mut cred: CREDENTIALW = std::mem::zeroed();
            cred.Type = CRED_TYPE_GENERIC;
            cred.TargetName = wname.as_ptr() as *mut u16;
            cred.CredentialBlob = data.as_ptr() as *mut u8;
            cred.CredentialBlobSize = (data.len() * 2) as u32;
            cred.Persist = CRED_PERSIST_LOCAL_MACHINE;
            assert_ne!(CredWriteW(&cred, 0), 0, "CredWriteW failed");
        }
        let got = read_credential(&target);
        unsafe {
            CredDeleteW(wname.as_ptr(), CRED_TYPE_GENERIC, 0);
        }
        assert_eq!(got.as_deref(), Some("not-a-real-key"));
        assert_eq!(read_credential(&target), None);
    }

    #[test]
    fn decodes_mo2_blob() {
        let blob: Vec<u8> = "abc123==".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(decode_utf16_blob(&blob).as_deref(), Some("abc123=="));
        assert_eq!(decode_utf16_blob(&[]), None);
        assert_eq!(decode_utf16_blob(&[0x61]), None);
        assert_eq!(decode_utf16_blob(&[0, 0]), None);
    }
}
