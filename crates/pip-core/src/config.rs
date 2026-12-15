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
use std::path::{Path, PathBuf};

pub fn config_dir() -> Result<PathBuf> {
    if let Ok(dir) = std::env::var("PIP_CONFIG_DIR")
        && !dir.trim().is_empty()
    {
        return Ok(PathBuf::from(dir));
    }
    if cfg!(windows) {
        let appdata = std::env::var("APPDATA").context("APPDATA is not set")?;
        Ok(PathBuf::from(appdata).join("pip"))
    } else if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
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
    if let Some(k) = nonempty(env.as_deref()) {
        return Ok((k, KeySource::Env));
    }
    let path_res = key_file();
    let file = match &path_res {
        Ok(path) => read_saved_key(path).map(|k| (k, path.clone())),
        Err(_) => None,
    };
    // Only touch the credential store when nothing earlier answered.
    let earlier = file.as_ref().is_some_and(|(k, _)| nonempty(Some(k)).is_some());
    let (mo2_key, mo2_oauth) =
        if earlier { (None, false) } else { (read_credential(MO2_KEY), credential_exists(MO2_OAUTH)) };
    let res = pick_key(env, file, mo2_key, mo2_oauth);
    if res.is_err()
        && let Err(e) = path_res
    {
        return Err(e);
    }
    res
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

const DPAPI_PREFIX: &str = "PIPDPAPI1:";

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

fn read_saved_key(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if let Some(hex) = trimmed.strip_prefix(DPAPI_PREFIX) {
        let encrypted = hex_decode(hex)?;
        let plain = unprotect(&encrypted).ok()?;
        let s = String::from_utf8(plain).ok()?;
        return nonempty(Some(&s));
    }
    nonempty(Some(trimmed))
}

#[cfg(windows)]
fn protect(data: &[u8]) -> Result<Vec<u8>> {
    dpapi(data, true)
}
#[cfg(windows)]
fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    dpapi(data, false)
}
#[cfg(not(windows))]
fn protect(data: &[u8]) -> Result<Vec<u8>> {
    Ok(data.to_vec())
}
#[cfg(not(windows))]
fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    Ok(data.to_vec())
}

#[cfg(windows)]
fn dpapi(data: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    // SAFETY: `input` points at `data` for the call; DPAPI allocates `out`,
    // which is copied and then released with LocalFree.
    unsafe {
        let ok = if encrypt {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            bail!("Windows could not {} Pip's Nexus key", if encrypt { "protect" } else { "read" });
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Ok(v)
    }
}

pub fn save_key(key: &str) -> Result<PathBuf> {
    let key = key.trim();
    if key.is_empty() || key.contains(char::is_whitespace) {
        bail!("that does not look like a Nexus API key");
    }
    let path = key_file()?;
    fs::create_dir_all(path.parent().unwrap())?;
    let payload = if cfg!(windows) {
        format!("{DPAPI_PREFIX}{}", hex_encode(&protect(key.as_bytes())?))
    } else {
        key.to_string()
    };
    write_private_key(&path, &payload)?;
    Ok(path)
}

#[cfg(unix)]
fn write_private_key(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let stem = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "nexus.key".into());
    let mut n = 0u64;
    let (tmp, mut f) = loop {
        let candidate = parent.join(format!(".{stem}.{}-{n}.pip-tmp", crate::paths::timestamp()));
        match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&candidate) {
            Ok(f) => break (candidate, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e.into()),
        }
    };
    let res = f.write_all(text.as_bytes()).and_then(|_| f.sync_all());
    drop(f);
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

#[cfg(not(unix))]
fn write_private_key(path: &Path, text: &str) -> Result<()> {
    crate::mo2::write_atomic(path, text)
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

#[cfg(windows)]
fn read_credential_blob(target: &str) -> Option<Vec<u8>> {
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
        Some(blob)
    }
}

/// Read a generic credential from Windows Credential Manager. `None` when it
/// is missing, unreadable, or not on Windows.
#[cfg(windows)]
fn read_credential(target: &str) -> Option<String> {
    decode_utf16_blob(&read_credential_blob(target)?)
}

#[cfg(windows)]
fn credential_exists(target: &str) -> bool {
    read_credential_blob(target).is_some_and(|b| !b.is_empty())
}

#[cfg(not(windows))]
fn read_credential(_target: &str) -> Option<String> {
    None
}

#[cfg(not(windows))]
fn credential_exists(_target: &str) -> bool {
    false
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
