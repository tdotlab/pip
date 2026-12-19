//! Installing a lock into an MO2 instance.
//!
//! Order of work: download into Pip's source-keyed cache, publish a copy to
//! MO2 downloads, extract into `<instance>/pip/staging`, build each mod folder
//! there, swap it into `mods/`, then rewrite the profile's modlist and
//! plugin files after backing them up to `<instance>/pip/backups/<time>`.
//!
//! `<instance>/pip/state.json` records what Pip installed, so a second run
//! skips unchanged mods and Pip never overwrites a folder it did not make
//! unless forced (and then the old folder goes to the backup). Replaced
//! managed folders are kept in `.pip-mod-backups` beside the physical mods
//! directory. A pending journal prevents silently accepting an interrupted swap.

use crate::fomod::{self, Choice, FileState};
use crate::layout::{self, Layout};
use crate::lock::{Lock, LockedFile, LockedMod, Remote};
use crate::mo2::{self, Instance, ModState, Profile};
use crate::plugins::{self, CheckReport, PluginInfo};
use crate::recipe::Target;
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(test)]
thread_local! { static FAIL_AT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") }; }

fn test_failure(point: &str) -> Result<()> {
    #[cfg(test)]
    if FAIL_AT.with(|f| f.get().split(',').any(|p| p == point)) {
        bail!("injected failure at {point}");
    }
    let _ = point;
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct Options {
    pub profile: Option<String>,
    pub dry_run: bool,
    /// Proceed while MO2 runs, and replace mod folders Pip did not create.
    pub force: bool,
    /// Proceed even while MO2 or New Vegas is running.
    pub ignore_running: bool,
    /// Replace existing mod folders Pip did not create (backing them up first).
    pub replace_foreign: bool,
    /// Add these mods without disabling Pip mods missing from the lock.
    pub partial: bool,
}

impl Options {
    pub fn allow_running(&self) -> bool {
        self.force || self.ignore_running
    }
    pub fn allow_foreign(&self) -> bool {
        self.force || self.replace_foreign
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModRecord {
    pub name: String,
    pub fingerprint: String,
    pub target: Target,
    #[serde(default)]
    pub root_files: Vec<String>,
    /// Lowercase relative path -> SHA-256 of each game-root file written by Pip.
    /// Used on upgrades to remove obsolete files only when provably untouched.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub root_file_hashes: BTreeMap<String, String>,
    /// Directory content SHA-256 captured at verified installation time for Data mods.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_digest: Option<String>,
    /// File states queried by this mod's FOMOD installer when it was installed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fomod_deps: BTreeMap<String, FileState>,
    /// True once `fomod_deps` has been recorded or verified for this install;
    /// false on legacy `state.json` records created before dependency tracking.
    #[serde(default)]
    pub fomod_deps_tracked: bool,
}

fn deserialize_owned_removed<'de, D>(deserializer: D) -> std::result::Result<BTreeMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Map(BTreeMap<String, String>),
        LegacySet(Vec<serde::de::IgnoredAny>),
    }
    match Raw::deserialize(deserializer)? {
        Raw::Map(m) => Ok(m),
        // Legacy name-only entries cannot prove the folder was not replaced by the user.
        Raw::LegacySet(items) => {
            let _ = items;
            Ok(BTreeMap::new())
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub pack: Option<String>,
    #[serde(default)]
    pub mods: BTreeMap<String, ModRecord>,
    /// Lowercase names of Pip-created Data mod folders that left the pack, mapped to
    /// their directory content SHA-256 at removal time. Pip only reclaims a removed
    /// folder without `--force` when its contents still match this digest.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "deserialize_owned_removed")]
    pub owned_removed: BTreeMap<String, String>,
    /// Manual steps the person has marked done, by lowercase name.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub steps_done: BTreeSet<String>,
}

impl State {
    pub fn path(inst: &Instance) -> PathBuf {
        inst.pip_dir().join("state.json")
    }
    pub fn load(inst: &Instance) -> Result<State> {
        let journal = inst.pip_dir().join("pending-mod-install.json");
        if journal.exists() {
            bail!(
                "an interrupted mod installation needs manual recovery; inspect {} or run `pipmod recover` (or use the Recovery banner in Pip) before retrying",
                journal.display()
            );
        }
        match fs::read_to_string(State::path(inst)) {
            Ok(t) => serde_json::from_str(&t).context("parsing pip/state.json"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(e).context("reading pip/state.json"),
        }
    }
    pub fn save(&self, inst: &Instance) -> Result<()> {
        use std::io::Write;
        fs::create_dir_all(inst.pip_dir())?;
        let text = serde_json::to_string_pretty(self)? + "\n";
        let mut n = 0u64;
        let (path, mut file) = loop {
            let path = inst.pip_dir().join(format!(".state-{}-{n}.tmp", crate::paths::timestamp()));
            match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(f) => break (path, f),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(e.into()),
            }
        };
        let result: Result<()> = file.write_all(text.as_bytes()).and_then(|_| file.sync_all()).map_err(Into::into);
        drop(file);
        if let Err(e) = result
            .and_then(|_| test_failure("state-save"))
            .and_then(|_| fs::rename(&path, State::path(inst)).map_err(Into::into))
        {
            fs::remove_file(&path).ok();
            return Err(e).context("saving pip/state.json");
        }
        Ok(())
    }
}

/// Record that a manual step is done (or not). Only `pip/state.json` changes.
pub fn mark_step(inst: &Instance, name: &str, done: bool) -> Result<()> {
    let mut state = State::load(inst)?;
    let key = name.to_lowercase();
    if done {
        state.steps_done.insert(key);
    } else {
        state.steps_done.remove(&key);
    }
    state.save(inst)
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub dry_run: bool,
    pub profile: String,
    pub downloaded: Vec<String>,
    pub installed: Vec<String>,
    pub up_to_date: Vec<String>,
    pub manual: Vec<ManualStep>,
    pub fomod: Vec<FomodReport>,
    pub notes: Vec<String>,
    pub load_order: Vec<String>,
    pub check: Option<CheckReport>,
    pub backup: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
pub struct ManualStep {
    pub name: String,
    pub steps: String,
    pub link: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct FomodReport {
    pub name: String,
    pub choices: Vec<Choice>,
}

fn nexus_link(id: u64) -> String {
    format!("https://www.nexusmods.com/{}/mods/{id}", crate::GAME_DOMAIN)
}

fn human(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

/// What a FOMOD installer sees while one mod of a pack is installed: the
/// game, the profile's other enabled mods, and the pack's mods listed before
/// this one. It depends on recipe order, not on what an earlier run left.
struct DataView {
    base: Vec<PathBuf>,
    earlier: Vec<PathBuf>,
    /// Lowercase names of plugins the profile has ticked.
    ticked: HashSet<String>,
}

impl DataView {
    /// `replaced` holds lowercase names of mods this run installs or disables.
    fn new(inst: &Instance, profile: &Profile, replaced: &HashSet<String>) -> Result<DataView> {
        let mut base: Vec<PathBuf> = inst.game_data().into_iter().collect();
        for e in profile.modlist()? {
            if e.state == ModState::Enabled
                && !replaced.contains(&e.name.to_lowercase())
                && crate::paths::check_single_name(&e.name, "modlist entry").is_ok()
            {
                base.push(inst.mods_dir.join(&e.name));
            }
        }
        base.push(inst.overwrite_dir.clone());
        let mut ticked: HashSet<String> = profile.active_plugins()?.iter().map(|s| s.to_lowercase()).collect();
        // `update_plugins` always ticks these.
        ticked.extend(plugins::BASE_MASTERS.iter().map(|s| s.to_lowercase()));
        Ok(DataView { base, earlier: Vec::new(), ticked })
    }

    fn state(&self, file: &str) -> FileState {
        if crate::paths::check_relative(file).is_err() {
            return FileState::Missing;
        }
        let has = |dirs: &[PathBuf]| dirs.iter().any(|d| crate::paths::find_ci(d, file).is_some());
        let from_pack = has(&self.earlier);
        if !from_pack && !has(&self.base) {
            return FileState::Missing;
        }
        let lower = crate::paths::components(file).join("/").to_lowercase();
        let is_plugin = lower.ends_with(".esp") || lower.ends_with(".esm");
        // Pip ticks every plugin of the mods it installs.
        if !is_plugin || from_pack || self.ticked.contains(&lower) { FileState::Active } else { FileState::Inactive }
    }
}

fn cache_path(m: &LockedMod, f: &LockedFile, inst: &Instance) -> Result<PathBuf> {
    check_mod_folder_name(&f.file_name)?;
    use sha2::{Digest, Sha256};
    let source = match (m.nexus_mod, f.file_id, &f.url) {
        (Some(mid), Some(fid), _) => format!("nexus:{mid}:{fid}"),
        (_, _, Some(url)) => format!("url:{url}"),
        _ => bail!("no way to download {}", f.file_name),
    };
    let identity = format!("{source}\n{}\n{:?}", f.file_name, f.size);
    let key: String = Sha256::digest(identity.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    Ok(inst.pip_dir().join("cache").join(key))
}

fn cache_valid(f: &LockedFile, cache: &Path) -> Option<String> {
    let dest = cache.join("archive").join(&f.file_name);
    let have = fs::metadata(&dest).ok().map(|m| m.len())?;
    if !f.size.is_none_or(|size| have == size) {
        return None;
    }
    let saved = fs::read_to_string(cache.join("sha256")).ok()?;
    if f.sha256.as_ref().is_some_and(|expected| expected != &saved) {
        return None;
    }
    let actual = crate::lock::archive_sha256(&dest).ok()?;
    (actual == saved).then_some(saved)
}

/// Whether this exact source has an intact cached archive.
pub fn archive_cached(m: &LockedMod, f: &LockedFile, inst: &Instance) -> bool {
    let Ok(cache) = cache_path(m, f, inst) else { return false };
    cache_valid(f, &cache).is_some() || existing_download_matches(f, inst)
}

fn existing_download_matches(f: &LockedFile, inst: &Instance) -> bool {
    let Some(expected) = &f.sha256 else { return false };
    let path = inst.downloads_dir.join(&f.file_name);
    fs::metadata(&path).ok().is_some_and(|meta| meta.is_file() && f.size.is_none_or(|size| size == meta.len()))
        && crate::lock::archive_sha256(&path).ok().as_ref() == Some(expected)
}

// Publish a separate, non-authoritative copy for MO2 and Builder. Never
// overwrite an existing archive or metadata, even on same-size collisions.
fn publish_download(
    m: &LockedMod,
    f: &LockedFile,
    inst: &Instance,
    cache: &Path,
    archive: &Path,
    archive_sha256: &str,
) -> Result<()> {
    let marker = cache.join("published");
    if let Ok(name) = fs::read_to_string(&marker)
        && check_mod_folder_name(&name).is_ok()
    {
        let prior = inst.downloads_dir.join(name);
        if prior.is_file() && crate::lock::archive_sha256(&prior)? == archive_sha256 {
            if let Some((mid, fid)) = m.nexus_mod.zip(f.file_id) {
                let mut meta_os = prior.as_os_str().to_owned();
                meta_os.push(".meta");
                let meta = PathBuf::from(meta_os);
                match fs::OpenOptions::new().write(true).create_new(true).open(&meta) {
                    Ok(file) => {
                        drop(file);
                        if let Err(e) = mo2::write_download_meta(
                            &prior,
                            mid,
                            fid,
                            &f.display_name,
                            m.nexus_name.as_deref().unwrap_or(&m.name),
                            f.version.as_deref(),
                        ) {
                            fs::remove_file(meta).ok();
                            return Err(e);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e.into()),
                }
            }
            return Ok(());
        }
    }
    fs::create_dir_all(&inst.downloads_dir)?;
    let path = Path::new(&f.file_name);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    for n in 0u64.. {
        let name = if n == 0 { f.file_name.clone() } else { format!("{stem}.pip-{n}{ext}") };
        let dest = inst.downloads_dir.join(&name);
        let mut meta_os = dest.as_os_str().to_owned();
        meta_os.push(".meta");
        let meta = PathBuf::from(meta_os);
        let nexus = m.nexus_mod.zip(f.file_id);
        let reserved_meta = if nexus.is_some() {
            match fs::OpenOptions::new().write(true).create_new(true).open(&meta) {
                Ok(file) => {
                    drop(file);
                    true
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        } else {
            if meta.exists() {
                continue;
            }
            false
        };
        let mut output = match fs::OpenOptions::new().write(true).create_new(true).open(&dest) {
            Ok(file) => file,
            Err(e) => {
                if reserved_meta {
                    fs::remove_file(&meta).ok();
                }
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    continue;
                }
                return Err(e.into());
            }
        };
        let copied = (|| -> Result<()> {
            std::io::copy(&mut fs::File::open(archive)?, &mut output)?;
            drop(output);
            if let Some((mid, fid)) = nexus {
                mo2::write_download_meta(
                    &dest,
                    mid,
                    fid,
                    &f.display_name,
                    m.nexus_name.as_deref().unwrap_or(&m.name),
                    f.version.as_deref(),
                )?;
            }
            fs::write(&marker, name)?;
            Ok(())
        })();
        if copied.is_err() {
            fs::remove_file(&dest).ok();
            if reserved_meta {
                fs::remove_file(&meta).ok();
            }
        }
        return copied;
    }
    unreachable!()
}

/// Make sure every archive of `m` is on disk; returns their paths.
fn fetch(
    m: &LockedMod,
    inst: &Instance,
    remote: &dyn Remote,
    report: &mut Report,
    log: &dyn Fn(&str),
) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for f in &m.files {
        if let Some(local) = &f.local {
            if !local.is_file() {
                bail!("archive {} is gone", local.display());
            }
            out.push(local.clone());
            continue;
        }
        let cache = cache_path(m, f, inst)?;
        let dest = cache.join("archive").join(&f.file_name);
        let digest = cache.join("sha256");
        let cached_hash = cache_valid(f, &cache);
        let hash = match cached_hash {
            Some(h) => h,
            None => {
                let reuse = existing_download_matches(f, inst);
                if !reuse {
                    log(&format!(
                        "downloading {} ({})",
                        f.file_name,
                        f.size.map(human).unwrap_or_else(|| "size unknown".into())
                    ));
                }
                fs::create_dir_all(&cache)?;
                // Never trust an interrupted or failed download as a cache hit.
                fs::remove_file(&digest).ok();
                let pending = cache.join("pending");
                if pending.exists() {
                    crate::paths::remove_dir_all_force(&pending)?;
                }
                fs::create_dir_all(&pending)?;
                let temp = pending.join(&f.file_name);
                let downloaded = if reuse {
                    fs::copy(inst.downloads_dir.join(&f.file_name), &temp).map_err(Into::into)
                } else {
                    match (m.nexus_mod, f.file_id, &f.url) {
                        (Some(mid), Some(fid), _) => remote.fetch_nexus(mid, fid, &temp, f.size),
                        (_, _, Some(url)) => remote.fetch_url(url, &temp, f.size),
                        _ => unreachable!(),
                    }
                };
                if let Err(e) = downloaded {
                    crate::paths::remove_dir_all_force(&pending).ok();
                    return Err(e);
                }
                let size = fs::metadata(&temp)?.len();
                if f.size.is_some_and(|expected| size != expected) {
                    crate::paths::remove_dir_all_force(&pending).ok();
                    bail!("downloaded {} has unexpected size", f.file_name);
                }
                let hash = crate::lock::archive_sha256(&temp)?;
                if f.sha256.as_ref().is_some_and(|expected| expected != &hash) {
                    crate::paths::remove_dir_all_force(&pending).ok();
                    bail!("archive {} has an unexpected digest", f.file_name);
                }
                fs::create_dir_all(dest.parent().unwrap())?;
                if dest.exists() {
                    crate::paths::clear_readonly(&dest);
                    fs::remove_file(&dest)?;
                }
                fs::rename(&temp, &dest)?;
                if let (Some(mid), Some(fid)) = (m.nexus_mod, f.file_id) {
                    mo2::write_download_meta(
                        &dest,
                        mid,
                        fid,
                        &f.display_name,
                        m.nexus_name.as_deref().unwrap_or(&m.name),
                        f.version.as_deref(),
                    )?;
                }
                fs::write(&digest, &hash)?;
                if reuse {
                    fs::write(cache.join("published"), &f.file_name).ok();
                }
                crate::paths::remove_dir_all_force(&pending).ok();
                if !reuse {
                    report.downloaded.push(f.file_name.clone());
                }
                hash
            }
        };
        publish_download(m, f, inst, &cache, &dest, &hash)?;
        out.push(dest);
    }
    Ok(out)
}

#[derive(Debug)]
struct SwapError {
    needs_recovery: bool,
    err: anyhow::Error,
}

impl From<anyhow::Error> for SwapError {
    fn from(err: anyhow::Error) -> Self {
        Self { needs_recovery: false, err }
    }
}

impl From<std::io::Error> for SwapError {
    fn from(err: std::io::Error) -> Self {
        Self { needs_recovery: false, err: err.into() }
    }
}

fn replace_dir(staged: &Path, target: &Path) -> Result<Option<PathBuf>, SwapError> {
    let parent = target.parent().ok_or_else(|| anyhow!("mod folder has no parent"))?;
    fs::create_dir_all(parent)?;
    // Prepare a complete copy on the target volume before moving the old mod.
    let mut n = 0u64;
    let candidate = loop {
        let p = parent.join(format!(".pip-new-{}-{n}", crate::paths::timestamp()));
        match fs::create_dir(&p) {
            Ok(()) => break p,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e.into()),
        }
    };
    if let Err(e) = test_failure("candidate-copy").and_then(|_| crate::paths::copy_merge(staged, &candidate)) {
        crate::paths::remove_dir_all_force(&candidate).ok();
        return Err(e.into());
    }
    let had_target = fs::symlink_metadata(target).is_ok();
    if !had_target {
        if let Err(e) = test_failure("final-rename").and_then(|_| fs::rename(&candidate, target).map_err(Into::into)) {
            crate::paths::remove_dir_all_force(&candidate).ok();
            return Err(SwapError {
                needs_recovery: false,
                err: e.context(format!("installing {}", target.display())),
            });
        }
        return Ok(None);
    }
    let physical_parent = match fs::canonicalize(parent) {
        Ok(path) => path,
        Err(e) => {
            crate::paths::remove_dir_all_force(&candidate).ok();
            return Err(e.into());
        }
    };
    let Some(backup_parent) = physical_parent.parent() else {
        crate::paths::remove_dir_all_force(&candidate).ok();
        return Err(anyhow!("mods directory has no same-volume parent for backups").into());
    };
    let backup_root = backup_parent.join(".pip-mod-backups");
    if let Err(e) = fs::create_dir_all(&backup_root) {
        crate::paths::remove_dir_all_force(&candidate).ok();
        return Err(e.into());
    }
    match fs::canonicalize(&backup_root) {
        Ok(path) if !path.starts_with(&physical_parent) => {}
        Ok(_) => {
            crate::paths::remove_dir_all_force(&candidate).ok();
            return Err(anyhow!("backup directory resolves inside the mods directory").into());
        }
        Err(e) => {
            crate::paths::remove_dir_all_force(&candidate).ok();
            return Err(e.into());
        }
    }
    let backup = loop {
        let p = backup_root.join(format!(
            "{}-{}-{n}",
            target.file_name().unwrap().to_string_lossy(),
            crate::paths::timestamp()
        ));
        if !p.exists() {
            break p;
        }
        n += 1;
    };
    if let Err(e) = fs::rename(target, &backup) {
        crate::paths::remove_dir_all_force(&candidate).ok();
        return Err(SwapError {
            needs_recovery: false,
            err: anyhow::Error::from(e).context(format!("backing up {}", target.display())),
        });
    }
    if let Err(e) = test_failure("final-rename")
        .and_then(|_| test_failure("rename-and-rollback"))
        .and_then(|_| fs::rename(&candidate, target).map_err(Into::into))
    {
        crate::paths::remove_dir_all_force(&candidate).ok();
        if let Err(rollback) =
            test_failure("rename-and-rollback").and_then(|_| fs::rename(&backup, target).map_err(Into::into))
        {
            return Err(SwapError {
                needs_recovery: true,
                err: anyhow!(
                    "installing {} failed: {e}; restoring failed: {rollback}; old folder remains at {}",
                    target.display(),
                    backup.display()
                ),
            });
        }
        return Err(SwapError { needs_recovery: false, err: e.context(format!("installing {}", target.display())) });
    }
    // Keep the backup: managed folders can contain files the user added.
    Ok(Some(backup))
}

fn dir_fingerprint(dir: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    let mut entries = Vec::new();
    for entry in walkdir::WalkDir::new(dir).follow_links(false) {
        let entry = entry?;
        if entry.path() == dir {
            continue;
        }
        let rel = entry.path().strip_prefix(dir)?.to_string_lossy().replace('\\', "/");
        entries.push((rel.to_lowercase(), rel, entry.path().to_path_buf(), entry.file_type()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut hash = Sha256::new();
    let mut buf = [0u8; 65536];
    for (_, rel, path, ft) in entries {
        if ft.is_symlink() {
            hash.update(b"l");
            hash.update(rel.as_bytes());
            hash.update([0]);
        } else if ft.is_dir() {
            hash.update(b"d");
            hash.update(rel.as_bytes());
            hash.update([0]);
        } else if ft.is_file() {
            hash.update(b"f");
            hash.update(rel.as_bytes());
            hash.update([0]);
            let mut file = fs::File::open(&path)?;
            let mut total = 0u64;
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                total += n as u64;
                hash.update(&buf[..n]);
            }
            hash.update(total.to_le_bytes());
        }
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn fomod_deps_changed(rec: &ModRecord, view: &DataView) -> bool {
    rec.fomod_deps.iter().any(|(file, expected)| view.state(file) != *expected)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FomodStaleness {
    UpToDate { mark_tracked: bool },
    NeedsReeval,
}

fn available_archive_path(m: &LockedMod, f: &LockedFile, inst: &Instance) -> Option<PathBuf> {
    if let Some(local) = &f.local {
        return local.is_file().then(|| local.clone());
    }
    let cache = cache_path(m, f, inst).ok()?;
    cache_valid(f, &cache)?;
    let archive = cache.join("archive").join(&f.file_name);
    archive.is_file().then_some(archive)
}

fn check_fomod_staleness(m: &LockedMod, rec: &ModRecord, inst: &Instance, view: &DataView) -> FomodStaleness {
    if m.target != Target::Data {
        return FomodStaleness::UpToDate { mark_tracked: false };
    }
    if rec.fomod_deps_tracked {
        return if fomod_deps_changed(rec, view) {
            FomodStaleness::NeedsReeval
        } else {
            FomodStaleness::UpToDate { mark_tracked: false }
        };
    }
    // Legacy state record created before `fomod_deps` tracking existed:
    // probe cached/local archives offline when available so plain mods migrate
    // silently while dependency-sensitive FOMODs re-evaluate safely.
    let available: Option<Vec<PathBuf>> = m.files.iter().map(|f| available_archive_path(m, f, inst)).collect();
    if let Some(paths) = available {
        for p in paths {
            match crate::archive::read_fomod_config(&p, m.subdir.as_deref()) {
                Ok(crate::archive::FomodProbe::Plain) => {}
                Ok(crate::archive::FomodProbe::Xml(bytes)) => {
                    if !fomod::parse(&bytes).is_ok_and(|module| !module.has_file_deps()) {
                        return FomodStaleness::NeedsReeval;
                    }
                }
                Ok(crate::archive::FomodProbe::NeedsFullExtract)
                | Ok(crate::archive::FomodProbe::ScriptInstaller(_))
                | Err(_) => return FomodStaleness::NeedsReeval,
            }
        }
        return FomodStaleness::UpToDate { mark_tracked: true };
    }
    // Missing archives cannot prove that a legacy installer had no dependencies.
    // Re-evaluate rather than silently preserving potentially stale selections.
    FomodStaleness::NeedsReeval
}

fn build_data_view(
    lock: &Lock,
    state: &State,
    inst: &Instance,
    profile: &Profile,
    partial: bool,
) -> Result<(HashSet<String>, DataView)> {
    let in_lock: HashSet<String> = lock.mods.iter().map(|m| m.name.to_lowercase()).collect();
    // Mods an earlier run installed that have left the pack.
    let previously: HashSet<String> = if partial {
        HashSet::new()
    } else {
        state
            .mods
            .iter()
            .filter(|(k, r)| r.target == Target::Data && !in_lock.contains(*k))
            .map(|(k, _)| k.clone())
            .collect()
    };
    let mut replaced = previously.clone();
    replaced.extend(lock.mods.iter().filter(|m| m.target == Target::Data).map(|m| m.name.to_lowercase()));
    let view = DataView::new(inst, profile, &replaced)?;
    Ok((previously, view))
}

/// Lowercase names of enabled Data mods in `lock` that need FOMOD re-evaluation
/// (either because a recorded `fileDependency` changed or a legacy state record
/// requires safe FOMOD migration).
pub fn stale_fomod_mods(
    lock: &Lock,
    state: &State,
    inst: &Instance,
    profile: Option<&str>,
    partial: bool,
) -> HashSet<String> {
    let Ok(prof) = inst.profile(profile) else {
        return HashSet::new();
    };
    let Ok((_, mut view)) = build_data_view(lock, state, inst, &prof, partial) else {
        return HashSet::new();
    };
    let mut stale = HashSet::new();
    for (index, m) in lock.mods.iter().enumerate() {
        if !m.enabled || m.target != Target::Data {
            continue;
        }
        view.earlier = lock.mods[..index]
            .iter()
            .filter(|e| e.target == Target::Data && e.enabled)
            .map(|e| inst.mods_dir.join(&e.name))
            .collect();
        let key = m.name.to_lowercase();
        if let Some(rec) = state.mods.get(&key)
            && mod_up_to_date(m, state, inst)
            && check_fomod_staleness(m, rec, inst, &view) == FomodStaleness::NeedsReeval
        {
            stale.insert(key);
        }
    }
    stale
}

/// Whether applying `lock` to `inst` will need to download any uncached file
/// from Nexus (including FOMOD dependency-triggered reinstalls).
pub fn needs_nexus_fetch(lock: &Lock, state: &State, inst: &Instance, profile: Option<&str>, partial: bool) -> bool {
    let profile_ok = inst.profile(profile).is_ok();
    let fomod_stale = stale_fomod_mods(lock, state, inst, profile, partial);
    lock.mods.iter().any(|m| {
        if !m.enabled || m.target == Target::Manual {
            return false;
        }
        let key = m.name.to_lowercase();
        let needs_reeval =
            fomod_stale.contains(&key) || (!profile_ok && state.mods.get(&key).is_some_and(|r| !r.fomod_deps_tracked));
        if mod_up_to_date(m, state, inst) && !needs_reeval {
            return false;
        }
        m.files.iter().any(|f| f.file_id.is_some() && !archive_cached(m, f, inst))
    })
}

fn install_data_mod(
    m: &LockedMod,
    archives: &[PathBuf],
    staging: &Path,
    view: &DataView,
    report: &mut Report,
) -> Result<(PathBuf, BTreeMap<String, FileState>)> {
    let out = staging.join("__out");
    fs::create_dir_all(&out)?;
    let file_state = |f: &str| view.state(f);
    let mut had_fomod = false;
    let mut fomod_deps = BTreeMap::new();
    for (i, a) in archives.iter().enumerate() {
        let ex = staging.join(format!("x{i}"));
        crate::archive::extract(a, &ex)?;
        let (lay, notes) = layout::detect(&ex, m.subdir.as_deref())?;
        report.notes.extend(notes.into_iter().map(|n| format!("{}: {n}", m.name)));
        match lay {
            Layout::Fomod { root, config } => {
                had_fomod = true;
                let module = fomod::load(&config)?;
                let res = fomod::resolve(&module, &m.fomod, &file_state)?;
                fomod_deps.extend(res.file_deps);
                report.notes.extend(res.notes.iter().map(|n| format!("{}: {n}", m.name)));
                fomod::install(&res.files, &root, &out)?;
                report.fomod.push(FomodReport { name: m.name.clone(), choices: res.choices });
            }
            Layout::Data { root } => {
                crate::paths::copy_merge(&root, &out)?;
            }
        }
        crate::paths::remove_dir_all_force(&ex).ok();
    }
    if !m.fomod.is_empty() && !had_fomod {
        bail!("recipe gives FOMOD choices for {}, but none of its archives have a FOMOD installer", m.name);
    }
    Ok((out, fomod_deps))
}

/// Whether a mod's recorded installation is still present on disk and matches its lock fingerprint.
pub fn mod_up_to_date(m: &LockedMod, state: &State, inst: &Instance) -> bool {
    let Some(rec) = state.mods.get(&m.name.to_lowercase()) else {
        return false;
    };
    if rec.fingerprint != m.fingerprint() || rec.target != m.target {
        return false;
    }
    match m.target {
        Target::Data => inst.mods_dir.join(&m.name).is_dir(),
        Target::GameRoot => {
            let Some(game) = inst.game_path.as_deref() else {
                return false;
            };
            rec.root_files.iter().all(|rel| crate::paths::find_ci(game, rel).is_some())
        }
        Target::Manual => true,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GameRootJournalEntry {
    rel: String,
    target: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    planned_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GameRootJournal {
    kind: String,
    #[serde(rename = "mod")]
    mod_name: String,
    target: PathBuf,
    rollback_dir: PathBuf,
    #[serde(default)]
    created: Vec<GameRootJournalEntry>,
    #[serde(default)]
    overwritten: Vec<GameRootJournalEntry>,
    #[serde(default)]
    removed: Vec<GameRootJournalEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_fingerprint: Option<String>,
    #[serde(default)]
    previous_record_captured: bool,
    #[serde(default)]
    previous_record: Option<ModRecord>,
    new_fingerprint: String,
    instructions: String,
}

/// Read-only summary of an interrupted install journal, including any conflicts
/// that block automatic recovery so the user can review before confirming.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRecovery {
    pub kind: String,
    pub mod_name: String,
    pub journal_path: PathBuf,
    pub rollback_dir: Option<PathBuf>,
    pub recoverable: bool,
    pub created: Vec<String>,
    pub overwritten: Vec<String>,
    pub removed: Vec<String>,
    pub conflicts: Vec<String>,
    pub message: String,
}

/// Verified outcome of an explicit game-root journal recovery.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryReport {
    pub mod_name: String,
    pub restored: Vec<String>,
    pub removed: Vec<String>,
}

struct GameRootPlan {
    sources: Vec<(String, PathBuf, PathBuf)>,
    journal: GameRootJournal,
    notes: Vec<String>,
}

impl GameRootJournal {
    fn rollback(&self) -> Result<()> {
        self.restore_files()?;
        Ok(())
    }

    fn restore_files(&self) -> Result<()> {
        let mut errors = Vec::new();
        let has_work = !self.created.is_empty() || !self.overwritten.is_empty() || !self.removed.is_empty();
        if has_work && let Err(e) = test_failure("game-root-rollback") {
            errors.push(e.to_string());
        }
        // Remove newly created files first (only if they exist as regular files).
        for entry in self.created.iter().rev() {
            crate::paths::clear_readonly(&entry.target);
            match fs::remove_file(&entry.target) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => errors.push(format!("{}: {e}", entry.target.display())),
            }
        }
        // Restore overwritten and removed files from their persisted snapshots.
        for entry in self.overwritten.iter().chain(self.removed.iter()).rev() {
            let Some(ref snap) = entry.snapshot else {
                errors.push(format!("{}: missing rollback snapshot path", entry.target.display()));
                continue;
            };
            if let Some(p) = entry.target.parent()
                && let Err(e) = fs::create_dir_all(p)
            {
                errors.push(format!("{}: {e}", entry.target.display()));
                continue;
            }
            if let Err(e) = atomic_game_root_copy(snap, &entry.target) {
                errors.push(format!("{}: {e}", entry.target.display()));
            }
        }
        if !errors.is_empty() {
            bail!("{}", errors.join("; "));
        }
        Ok(())
    }

    fn commit(&self) {
        if self.rollback_dir.exists() {
            crate::paths::remove_dir_all_force(&self.rollback_dir).ok();
        }
    }
}

fn check_game_root_recovery_conflicts(journal: &GameRootJournal, inst: &Instance) -> Vec<String> {
    let mut conflicts = Vec::new();
    let state = match fs::read_to_string(State::path(inst)) {
        Ok(text) => serde_json::from_str::<State>(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
        Err(e) => {
            conflicts.push(format!("cannot read state: {e}"));
            return conflicts;
        }
    };
    match state {
        Err(e) => conflicts.push(format!("cannot parse state: {e}")),
        Ok(state) => {
            let current = state.mods.get(&journal.mod_name.to_lowercase());
            let fingerprint = current.map(|r| &r.fingerprint);
            if fingerprint != journal.previous_fingerprint.as_ref()
                && (fingerprint != Some(&journal.new_fingerprint) || !journal.previous_record_captured)
            {
                conflicts.push(
                    "state record changed or previous record is unavailable; manual reconciliation required".into(),
                );
            }
        }
    }
    let Some(game) = inst.game_path.as_deref() else {
        conflicts.push("MO2 instance has no gamePath configured".into());
        return conflicts;
    };
    let game_canon = fs::canonicalize(game).unwrap_or_else(|_| game.to_path_buf());
    let rb_canon = fs::canonicalize(&journal.rollback_dir).unwrap_or_else(|_| journal.rollback_dir.clone());

    let check_in_game = |entry: &GameRootJournalEntry, conflicts: &mut Vec<String>| -> bool {
        if let Err(e) = crate::paths::check_relative(&entry.rel) {
            conflicts.push(format!("{}: invalid journal path ({e})", entry.rel));
            return false;
        }
        if let Some(parent) = entry.target.parent().and_then(|p| fs::canonicalize(p).ok())
            && !parent.starts_with(&game_canon)
        {
            conflicts.push(format!("{}: target {} escapes the game folder", entry.rel, entry.target.display()));
            return false;
        }
        true
    };

    for entry in &journal.created {
        if !check_in_game(entry, &mut conflicts) {
            continue;
        }
        match fs::symlink_metadata(&entry.target) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => conflicts.push(format!("{}: cannot inspect file ({e})", entry.rel)),
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                conflicts.push(format!("{}: exists as a non-file or symlink; refusing to remove", entry.rel));
            }
            Ok(_) => {
                let actual = crate::lock::archive_sha256(&entry.target).ok();
                if entry.planned_sha256.is_none() || actual != entry.planned_sha256 {
                    conflicts.push(format!(
                        "{}: file was modified or replaced after the interrupted install; refusing to delete user edits",
                        entry.rel
                    ));
                }
            }
        }
    }

    for entry in &journal.overwritten {
        if !check_in_game(entry, &mut conflicts) {
            continue;
        }
        let Some(ref snap) = entry.snapshot else {
            conflicts.push(format!("{}: missing rollback snapshot path in journal", entry.rel));
            continue;
        };
        let snap_canon = fs::canonicalize(snap).ok();
        let snap_ok = snap_canon.as_ref().is_some_and(|p| p.starts_with(&rb_canon))
            && entry.snapshot_sha256.is_some()
            && crate::lock::archive_sha256(snap).ok() == entry.snapshot_sha256;
        if !snap_ok {
            conflicts.push(format!("{}: rollback snapshot {} is missing or corrupted", entry.rel, snap.display()));
            continue;
        }
        match fs::symlink_metadata(&entry.target) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => conflicts.push(format!("{}: cannot inspect file ({e})", entry.rel)),
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                conflicts.push(format!("{}: exists as a non-file or symlink; refusing to overwrite", entry.rel));
            }
            Ok(_) => {
                let actual = crate::lock::archive_sha256(&entry.target).ok();
                let matches_expected = (entry.planned_sha256.is_some() && actual == entry.planned_sha256)
                    || actual == entry.snapshot_sha256;
                if !matches_expected {
                    conflicts.push(format!(
                        "{}: file was modified after the interrupted install; refusing to overwrite user edits",
                        entry.rel
                    ));
                }
            }
        }
    }

    for entry in &journal.removed {
        if !check_in_game(entry, &mut conflicts) {
            continue;
        }
        let Some(ref snap) = entry.snapshot else {
            conflicts.push(format!("{}: missing rollback snapshot path in journal", entry.rel));
            continue;
        };
        let snap_canon = fs::canonicalize(snap).ok();
        let snap_ok = snap_canon.as_ref().is_some_and(|p| p.starts_with(&rb_canon))
            && entry.snapshot_sha256.is_some()
            && crate::lock::archive_sha256(snap).ok() == entry.snapshot_sha256;
        if !snap_ok {
            conflicts.push(format!("{}: rollback snapshot {} is missing or corrupted", entry.rel, snap.display()));
            continue;
        }
        match fs::symlink_metadata(&entry.target) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => conflicts.push(format!("{}: cannot inspect file ({e})", entry.rel)),
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                conflicts.push(format!("{}: exists as a non-file or symlink; refusing to overwrite", entry.rel));
            }
            Ok(_) => {
                let actual = crate::lock::archive_sha256(&entry.target).ok();
                if actual != entry.snapshot_sha256 {
                    conflicts.push(format!(
                        "{}: a different file now exists at this path; refusing to overwrite user file",
                        entry.rel
                    ));
                }
            }
        }
    }

    conflicts
}

/// Inspect any pending interrupted-install journal without changing anything on disk.
pub fn inspect_pending_install(inst: &Instance) -> Result<Option<PendingRecovery>> {
    let journal_path = inst.pip_dir().join("pending-mod-install.json");
    let text = match fs::read_to_string(&journal_path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", journal_path.display())),
    };
    let raw: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            return Ok(Some(PendingRecovery {
                kind: "corrupt".into(),
                mod_name: String::new(),
                journal_path: journal_path.clone(),
                rollback_dir: None,
                recoverable: false,
                created: vec![],
                overwritten: vec![],
                removed: vec![],
                conflicts: vec![format!("journal JSON could not be parsed: {e}")],
                message: format!(
                    "An interrupted installation journal at {} is unreadable. Inspect the game/mod folders and backups manually before removing it.",
                    journal_path.display()
                ),
            }));
        }
    };
    if raw.get("kind").and_then(|v| v.as_str()) != Some("game-root") {
        let target = raw.get("target").and_then(|v| v.as_str()).unwrap_or("unknown");
        return Ok(Some(PendingRecovery {
            kind: raw.get("kind").and_then(|v| v.as_str()).unwrap_or("data").into(),
            mod_name: Path::new(target).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            journal_path: journal_path.clone(),
            rollback_dir: raw.get("backup_root").and_then(|v| v.as_str()).map(PathBuf::from),
            recoverable: false,
            created: vec![],
            overwritten: vec![],
            removed: vec![],
            conflicts: vec!["mod-folder swap journals require manual reconciliation".into()],
            message: format!(
                "An interrupted mod folder swap needs manual recovery. Inspect {} and the mod backups before retrying.",
                journal_path.display()
            ),
        }));
    }
    let journal: GameRootJournal = serde_json::from_value(raw)
        .with_context(|| format!("parsing game-root install journal {}", journal_path.display()))?;
    let conflicts = check_game_root_recovery_conflicts(&journal, inst);
    let recoverable = conflicts.is_empty();
    let restore_count = journal.overwritten.len() + journal.removed.len();
    let create_count = journal.created.len();
    let message = if recoverable {
        format!(
            "An interrupted game-folder install of {} left a recovery journal. Confirm recovery to restore {restore_count} file(s) and remove {create_count} newly created file(s).",
            journal.mod_name
        )
    } else {
        format!(
            "An interrupted game-folder install of {} cannot be automatically recovered because {} conflict(s) were found (user-edited or missing files are protected). Resolve the conflicts below before retrying recovery.",
            journal.mod_name,
            conflicts.len()
        )
    };
    Ok(Some(PendingRecovery {
        kind: journal.kind,
        mod_name: journal.mod_name,
        journal_path,
        rollback_dir: Some(journal.rollback_dir),
        recoverable,
        created: journal.created.iter().map(|e| e.rel.clone()).collect(),
        overwritten: journal.overwritten.iter().map(|e| e.rel.clone()).collect(),
        removed: journal.removed.iter().map(|e| e.rel.clone()).collect(),
        conflicts,
        message,
    }))
}

/// Safely recover an interrupted `game-root` install journal after explicit
/// user confirmation: verifies no user-edited conflicts exist before mutating
/// any file, restores overwritten and removed files from `rollback_dir`,
/// removes newly created files, verifies the final on-disk state, and only
/// then removes `rollback_dir` and clears the journal.
pub fn recover_game_root_journal_checked(inst: &Instance, identity: &str) -> Result<RecoveryReport> {
    if identity.is_empty() {
        bail!("the selected instance or recovery journal changed; review recovery again");
    }
    recover_game_root_journal_inner(inst, Some(identity))
}

pub fn recover_game_root_journal(inst: &Instance) -> Result<RecoveryReport> {
    recover_game_root_journal_inner(inst, None)
}

fn recover_game_root_journal_inner(inst: &Instance, identity: Option<&str>) -> Result<RecoveryReport> {
    let _operation = acquire_operation_lock(inst)?;
    if !cfg!(test)
        && let Some(why) = mo2::check_busy()?
    {
        bail!("{why}. Close Mod Organizer 2 and Fallout: New Vegas before recovering.");
    }
    let journal_path = inst.pip_dir().join("pending-mod-install.json");
    let bytes = fs::read(&journal_path)
        .with_context(|| format!("reading pending install journal {}", journal_path.display()))?;
    if let Some(expected) = identity {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(serde_json::to_vec(inst)?);
        hash.update(&bytes);
        let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if actual != expected {
            bail!("the selected instance or recovery journal changed; review recovery again");
        }
    }
    let journal: GameRootJournal = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing pending game-root install journal {}", journal_path.display()))?;
    if journal.kind != "game-root" {
        bail!("pending install journal is {:?}, not \"game-root\"", journal.kind);
    }
    let conflicts = check_game_root_recovery_conflicts(&journal, inst);
    if !conflicts.is_empty() {
        bail!(
            "cannot safely recover game-root install for {} due to {} conflict(s):\n  - {}\nResolve or back up these files first; nothing was changed.",
            journal.mod_name,
            conflicts.len(),
            conflicts.join("\n  - ")
        );
    }

    // Perform restoration while keeping rollback_dir intact until post-recovery verification passes.
    journal.restore_files()?;

    // Verify every created file is gone and every restored file matches its snapshot digest.
    let mut verify_errors = Vec::new();
    for entry in &journal.created {
        if entry.target.exists() {
            verify_errors.push(format!("{}: still exists after recovery", entry.rel));
        }
    }
    for entry in journal.overwritten.iter().chain(journal.removed.iter()) {
        match crate::lock::archive_sha256(&entry.target) {
            Ok(actual) if Some(actual.as_str()) == entry.snapshot_sha256.as_deref() => {}
            Ok(_) => verify_errors.push(format!("{}: restored digest mismatch", entry.rel)),
            Err(e) => verify_errors.push(format!("{}: unreadable after recovery ({e})", entry.rel)),
        }
    }
    if !verify_errors.is_empty() {
        bail!(
            "recovery verification failed (snapshots preserved at {} and journal kept at {}): {}",
            journal.rollback_dir.display(),
            journal_path.display(),
            verify_errors.join("; ")
        );
    }

    if journal.previous_record_captured {
        let mut state: State = match fs::read_to_string(State::path(inst)) {
            Ok(text) => serde_json::from_str(&text).context("parsing pip/state.json during recovery")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(e) => return Err(e.into()),
        };
        let key = journal.mod_name.to_lowercase();
        if let Some(record) = &journal.previous_record {
            state.mods.insert(key, record.clone());
        } else {
            state.mods.remove(&key);
        }
        state.save(inst)?;
    }
    test_failure("recovery-clear-journal")?;
    fs::remove_file(&journal_path).context("clearing recovered game-root install journal")?;
    journal.commit();
    Ok(RecoveryReport {
        mod_name: journal.mod_name,
        restored: journal.overwritten.iter().chain(journal.removed.iter()).map(|e| e.rel.clone()).collect(),
        removed: journal.created.iter().map(|e| e.rel.clone()).collect(),
    })
}

fn new_game_root_rollback_dir(inst: &Instance) -> PathBuf {
    let base = inst.pip_dir();
    let stamp = crate::paths::timestamp();
    let mut n = 0u32;
    loop {
        let p = base.join(format!(".pip-game-root-rollback-{stamp}-{n}"));
        if !p.exists() {
            return p;
        }
        n += 1;
    }
}

fn write_install_journal(journal: &Path, data: &serde_json::Value) -> Result<()> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(journal)?;
    let write_res = file.write_all(serde_json::to_string_pretty(data)?.as_bytes()).and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = write_res {
        fs::remove_file(journal).ok();
        return Err(e.into());
    }
    Ok(())
}

/// Phase 1 of game-root installation: extract archives in staging, compute all
/// creates, overwrites, and verified-untouched obsolete removals, and snapshot
/// every file that will be overwritten or removed BEFORE mutating `game`.
#[allow(clippy::too_many_arguments)]
fn plan_game_root(
    m: &LockedMod,
    archives: &[PathBuf],
    staging: &Path,
    game: &Path,
    backup: &Path,
    rollback_dir: &Path,
    rec: Option<&ModRecord>,
    other_root_files: &HashSet<String>,
    fp: &str,
) -> Result<GameRootPlan> {
    let previous: &[String] = rec.map(|r| r.root_files.as_slice()).unwrap_or(&[]);
    let previous_hashes = rec.map(|r| &r.root_file_hashes);
    let mut backed_up: HashSet<String> = previous.iter().map(|s| s.to_lowercase()).collect();

    // Extract every archive first and resolve final source per relative path (later archive wins).
    let mut planned_order: Vec<String> = Vec::new();
    let mut planned_map: HashMap<String, (String, PathBuf)> = HashMap::new();
    for (i, a) in archives.iter().enumerate() {
        let ex = staging.join(format!("x{i}"));
        crate::archive::extract(a, &ex)?;
        let root = layout::detect_game_root(&ex, m.subdir.as_deref())?;
        for e in walkdir::WalkDir::new(&root).follow_links(false) {
            let e = e.with_context(|| format!("scanning extracted game-root files for {}", m.name))?;
            if e.file_type().is_symlink() {
                bail!("refusing symlink in game-root archive for {}: {}", m.name, e.path().display());
            }
            if !e.file_type().is_file() {
                continue;
            }
            let rel = e.path().strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            crate::paths::check_relative(&rel)?;
            let key = rel.to_lowercase();
            if !planned_map.contains_key(&key) {
                planned_order.push(key.clone());
            }
            planned_map.insert(key, (rel, e.path().to_path_buf()));
        }
    }

    let mut sources: Vec<(String, PathBuf, PathBuf)> = Vec::new();
    let mut created: Vec<GameRootJournalEntry> = Vec::new();
    let mut overwritten: Vec<GameRootJournalEntry> = Vec::new();
    let mut removed: Vec<GameRootJournalEntry> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    for key in &planned_order {
        let (rel, src) = planned_map.get(key).unwrap();
        let planned_sha256 = Some(crate::lock::archive_sha256(src)?);
        let target = crate::paths::join_ci_create(game, rel)?;
        if target.exists() && !target.is_file() {
            bail!("game-root destination is not a file: {}", target.display());
        }
        if target.is_file() {
            if backed_up.insert(key.clone()) {
                let b = backup.join("game-root").join(rel);
                fs::create_dir_all(b.parent().unwrap())?;
                fs::copy(&target, &b)?;
            }
            let rb = rollback_dir.join(rel);
            fs::create_dir_all(rb.parent().unwrap())?;
            fs::copy(&target, &rb)?;
            let snapshot_sha256 = Some(crate::lock::archive_sha256(&rb)?);
            overwritten.push(GameRootJournalEntry {
                rel: rel.clone(),
                target: target.clone(),
                snapshot: Some(rb),
                planned_sha256,
                snapshot_sha256,
            });
        } else {
            created.push(GameRootJournalEntry {
                rel: rel.clone(),
                target: target.clone(),
                snapshot: None,
                planned_sha256,
                snapshot_sha256: None,
            });
        }
        sources.push((rel.clone(), src.clone(), target));
    }

    // Safely schedule removal of obsolete files from the previous version only when
    // no other game-root mod owns them AND their on-disk digest matches what Pip installed.
    for old_rel in previous {
        let key = old_rel.to_lowercase();
        if planned_map.contains_key(&key) {
            continue;
        }
        let Some(existing) = crate::paths::find_ci(game, old_rel).filter(|p| p.is_file()) else {
            continue;
        };
        if other_root_files.contains(&key) {
            notes.push(format!(
                "{}: obsolete game-folder file {old_rel} is still used by another mod; left in place",
                m.name
            ));
            continue;
        }
        let expected_hash = previous_hashes.and_then(|h| h.get(&key));
        let matches_installed = expected_hash
            .is_some_and(|exp| crate::lock::archive_sha256(&existing).ok().as_deref() == Some(exp.as_str()));
        if !matches_installed {
            notes.push(format!(
                "{}: obsolete game-folder file {old_rel} was modified or unverified; left in place",
                m.name
            ));
            continue;
        }
        let rb = rollback_dir.join(old_rel);
        fs::create_dir_all(rb.parent().unwrap())?;
        fs::copy(&existing, &rb)?;
        let snapshot_sha256 = Some(crate::lock::archive_sha256(&rb)?);
        removed.push(GameRootJournalEntry {
            rel: old_rel.clone(),
            target: existing,
            snapshot: Some(rb),
            planned_sha256: None,
            snapshot_sha256,
        });
    }

    let journal = GameRootJournal {
        kind: "game-root".into(),
        mod_name: m.name.clone(),
        target: game.to_path_buf(),
        rollback_dir: rollback_dir.to_path_buf(),
        created,
        overwritten,
        removed,
        previous_fingerprint: rec.map(|r| r.fingerprint.clone()),
        previous_record_captured: true,
        previous_record: rec.cloned(),
        new_fingerprint: fp.to_string(),
        instructions: "Inspect the game folder and rollback_dir snapshots. Run recovery (or restore overwritten/removed files from rollback_dir and delete created files), then remove this journal and rollback_dir.".into(),
    };
    Ok(GameRootPlan { sources, journal, notes })
}

// Stage each file on the destination volume; interruption before rename leaves
// the old destination (or its absence) intact, never a partial destination.
fn atomic_game_root_copy(src: &Path, target: &Path) -> Result<()> {
    use std::io::Write;
    let parent = target.parent().ok_or_else(|| anyhow!("game-root target has no parent"))?;
    fs::create_dir_all(parent)?;
    let mut n = 0u64;
    let (temp, mut out) = loop {
        let path = parent.join(format!(".pip-copy-{}-{n}.tmp", crate::paths::timestamp()));
        match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(f) => break (path, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e.into()),
        }
    };
    let result = (|| -> Result<()> {
        #[cfg(test)]
        if test_failure("copy-interrupted").is_err() {
            out.write_all(b"partial")?;
            bail!("injected interruption during copy");
        }
        std::io::copy(&mut fs::File::open(src)?, &mut out)?;
        out.flush()?;
        out.sync_all()?;
        drop(out);
        fs::set_permissions(&temp, fs::metadata(src)?.permissions())?;
        test_failure("copy-before-rename")?;
        let original_permissions = match fs::metadata(target) {
            Ok(metadata) => Some(metadata.permissions()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        crate::paths::clear_readonly(target);
        if let Err(err) =
            test_failure("rename-after-readonly").and_then(|_| fs::rename(&temp, target).map_err(Into::into))
        {
            if let Some(permissions) = original_permissions {
                fs::set_permissions(target, permissions).with_context(|| {
                    format!("rename failed ({err:#}) and restoring permissions on {} failed", target.display())
                })?;
            }
            return Err(err);
        }
        Ok(())
    })();
    if result.is_err() {
        crate::paths::clear_readonly(&temp);
        fs::remove_file(&temp).ok();
    }
    result
}

/// Phase 3 of game-root installation: copy planned files and remove verified
/// untouched obsolete files after `pending-mod-install.json` has been synced.
fn execute_game_root(plan: &GameRootPlan) -> Result<(Vec<String>, BTreeMap<String, String>)> {
    let mut written = Vec::with_capacity(plan.sources.len());
    let mut hashes = BTreeMap::new();
    for (rel, src, target) in &plan.sources {
        if let Some(p) = target.parent() {
            fs::create_dir_all(p)?;
        }
        atomic_game_root_copy(src, target).with_context(|| format!("copying {rel} into the game folder"))?;
        let digest = crate::lock::archive_sha256(target)?;
        hashes.insert(rel.to_lowercase(), digest);
        written.push(rel.clone());
    }
    for entry in &plan.journal.removed {
        crate::paths::clear_readonly(&entry.target);
        match fs::remove_file(&entry.target) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("removing obsolete game-folder file {}", entry.rel)),
        }
    }
    Ok((written, hashes))
}

/// Every plugin MO2 would show: game Data, then enabled mods from lowest to
/// highest priority (later wins), then overwrite.
pub fn collect_plugins(
    inst: &Instance,
    modlist: &[mo2::ModlistEntry],
) -> (HashMap<String, PluginInfo>, Vec<(String, String)>) {
    let mut dirs = Vec::new();
    if let Some(d) = inst.game_data() {
        dirs.push(d);
    }
    for e in modlist.iter().rev() {
        if e.state == ModState::Enabled && crate::paths::check_single_name(&e.name, "modlist entry").is_ok() {
            dirs.push(inst.mods_dir.join(&e.name));
        }
    }
    dirs.push(inst.overwrite_dir.clone());
    let mut infos = HashMap::new();
    let mut bad = Vec::new();
    for d in dirs {
        for p in plugins::list_in(&d) {
            match plugins::read(&p) {
                Ok(i) => {
                    infos.insert(i.name.to_lowercase(), i);
                }
                Err(e) => bad.push((p.display().to_string(), format!("{e:#}"))),
            }
        }
    }
    (infos, bad)
}

/// A plugin's date before Pip changed it, kept in the backup.
#[derive(Debug, Serialize, Deserialize)]
struct OldDate {
    path: PathBuf,
    /// Seconds since 1970-01-01 UTC.
    modified: i64,
}

fn unix_seconds(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

/// Give each plugin file the date that matches its place in the load order,
/// as MO2 does when it launches the game (see `plugins`). This reaches
/// plugins Pip did not install, game Data included, and changes nothing but
/// the dates; the old ones go into the backup first. Returns how many moved.
fn date_plugins(order: &[String], infos: &HashMap<String, PluginInfo>, backup: &Path) -> Result<usize> {
    let mut changes = Vec::new();
    let mut old = Vec::new();
    for (i, name) in order.iter().enumerate() {
        let Some(info) = infos.get(&name.to_lowercase()) else { continue };
        let have = fs::metadata(&info.path)
            .and_then(|m| m.modified())
            .with_context(|| format!("reading the date of {}", info.path.display()))?;
        let want = plugins::file_time(i);
        if have != want {
            old.push(OldDate { path: info.path.clone(), modified: unix_seconds(have) });
            changes.push((info.path.clone(), want));
        }
    }
    if changes.is_empty() {
        return Ok(0);
    }
    fs::create_dir_all(backup)?;
    fs::write(backup.join("plugin-dates.json"), serde_json::to_string_pretty(&old)? + "\n")?;
    let mut applied: Vec<(PathBuf, SystemTime)> = Vec::new();
    for (path, want) in &changes {
        let prev = fs::metadata(path).and_then(|m| m.modified()).ok();
        if let Err(e) = plugins::set_modified(path, *want) {
            for (p, orig) in applied.into_iter().rev() {
                let _ = plugins::set_modified(&p, orig);
            }
            return Err(e).with_context(|| {
                format!("setting the date of {}; close the game and Mod Organizer, then try again", path.display())
            });
        }
        if let Some(orig) = prev {
            applied.push((path.clone(), orig));
        }
    }
    Ok(changes.len())
}

/// A backup folder nothing has used yet.
fn new_backup_dir(inst: &Instance) -> PathBuf {
    let root = inst.pip_dir().join("backups");
    let stamp = crate::paths::timestamp();
    let mut dir = root.join(&stamp);
    let mut n = 1;
    while dir.exists() {
        n += 1;
        dir = root.join(format!("{stamp}-{n}"));
    }
    dir
}

/// Refuse to touch anything Pip must not: another game's instance, or one
/// that MO2 or the game has open.
fn writable(inst: &Instance, opts: &Options) -> Result<()> {
    // No override: New Vegas files (and xNVSE in the game folder) never
    // belong in another game's instance.
    if !inst.is_new_vegas() {
        bail!(
            "{} is a {} instance, not New Vegas; Pip only installs into New Vegas (or TTW) instances",
            inst.base_dir.display(),
            inst.game_name.as_deref().unwrap_or("unknown-game")
        );
    }
    if !opts.allow_running()
        && !opts.dry_run
        && !cfg!(test)
        && let Some(why) = mo2::check_busy()?
    {
        bail!(why);
    }
    Ok(())
}

/// Repair the load order without installing or switching any mod: masters go
/// first, the official DLC is ticked, and the plugin files are dated to match.
pub fn fix_order(inst: &Instance, opts: &Options) -> Result<Report> {
    State::load(inst)?;
    writable(inst, opts)?;
    let profile = inst.profile(opts.profile.as_deref())?;
    let mut report = Report { dry_run: opts.dry_run, profile: profile.name.clone(), ..Default::default() };
    if opts.dry_run {
        report.notes.push("dry run: nothing was written".into());
        return Ok(report);
    }
    let backup = new_backup_dir(inst);
    profile.backup(&backup.join("profile"))?;
    report.backup = Some(backup.clone());
    update_plugins(inst, &profile, &profile.modlist()?, &[], &backup, &mut report)?;
    Ok(report)
}

fn update_plugins(
    inst: &Instance,
    profile: &Profile,
    modlist: &[mo2::ModlistEntry],
    pip_mods: &[&LockedMod],
    backup: &Path,
    report: &mut Report,
) -> Result<()> {
    let (infos, bad) = collect_plugins(inst, modlist);
    let existing_order = profile.load_order()?;
    let existing_active = profile.active_plugins()?;
    let mut preferred = existing_order.clone();
    let mut pip_plugins = Vec::new();
    for m in pip_mods.iter().filter(|m| m.enabled) {
        for p in plugins::list_in(&inst.mods_dir.join(&m.name)) {
            let n = p.file_name().unwrap().to_string_lossy().into_owned();
            pip_plugins.push(n.to_lowercase());
            if !preferred.iter().any(|x| x.eq_ignore_ascii_case(&n)) {
                preferred.push(n);
            }
        }
    }
    let all: Vec<PluginInfo> = infos.values().cloned().collect();
    let full = plugins::order(&all, &preferred);
    let mut active: HashSet<String> = existing_active.iter().map(|s| s.to_lowercase()).collect();
    // The game and its official DLC are always ticked: mods assume the DLC,
    // and a fresh MO2 profile ticks only FalloutNV.esm.
    let dlc: Vec<&str> = plugins::BASE_MASTERS[1..]
        .iter()
        .copied()
        .filter(|b| infos.contains_key(&b.to_lowercase()) && !active.contains(&b.to_lowercase()))
        .collect();
    if !dlc.is_empty() {
        report.notes.push(format!("ticked official DLC: {}", dlc.join(", ")));
    }
    active.extend(plugins::BASE_MASTERS.iter().map(|b| b.to_lowercase()));
    active.extend(pip_plugins);
    let active_in_order: Vec<String> = full.iter().filter(|n| active.contains(&n.to_lowercase())).cloned().collect();
    profile.write_plugins(&active_in_order, &full)?;
    let dated = date_plugins(&full, &infos, backup)?;
    if dated > 0 {
        report
            .notes
            .push(format!("dated {dated} plugin file(s) to match the load order; the old dates are in the backup"));
    }
    let mut check = plugins::check(&active_in_order, &infos);
    check.unreadable.extend(bad);
    report.load_order = active_in_order;
    report.check = Some(check);
    Ok(())
}

fn check_mod_folder_name(name: &str) -> Result<()> {
    crate::paths::check_single_name(name, "mod folder name")
}

// Keep this file permanently: removing it would let another process lock a
// different inode while an existing operation still holds the original lock.
fn acquire_operation_lock(inst: &Instance) -> Result<fs::File> {
    fs::create_dir_all(inst.pip_dir())?;
    let path = inst.pip_dir().join("operation.lock");
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("opening instance operation lock {}", path.display()))?;
    file.try_lock().with_context(|| format!("another instance operation is running (lock {})", path.display()))?;
    Ok(file)
}

pub fn apply(lock: &Lock, inst: &Instance, remote: &dyn Remote, opts: &Options, log: &dyn Fn(&str)) -> Result<Report> {
    let _operation = acquire_operation_lock(inst)?;
    let journal = inst.pip_dir().join("pending-mod-install.json");
    let state = State::load(inst)?;
    for m in &lock.mods {
        check_mod_folder_name(&m.name)?;
        if let Some(subdir) = &m.subdir {
            crate::paths::check_relative(subdir)?;
        }
        if m.target == Target::Manual || !m.enabled {
            continue;
        }
        for f in &m.files {
            if f.local.is_none() {
                check_mod_folder_name(&f.file_name)?;
            }
        }
        let current = mod_up_to_date(m, &state, inst);
        for f in &m.files {
            if let Some(path) = &f.local {
                if current
                    && f.sha256.is_some()
                    && matches!(fs::metadata(path), Err(ref e) if e.kind() == std::io::ErrorKind::NotFound)
                {
                    continue;
                }
                let actual = crate::lock::archive_sha256(path)?;
                if f.sha256.as_deref() != Some(actual.as_str()) {
                    bail!("local archive {} changed or has no digest; plan the pack again", path.display());
                }
            }
        }
    }
    writable(inst, opts)?;
    let profile = inst.profile(opts.profile.as_deref())?;
    let mut report = Report { dry_run: opts.dry_run, profile: profile.name.clone(), ..Default::default() };
    if lock.mods.iter().any(|m| m.target == Target::GameRoot && m.enabled) && inst.game_path.is_none() {
        bail!("this pack installs into the game folder, but the instance has no gamePath");
    }
    let mut state = state;
    let backup = new_backup_dir(inst);
    let staging_root = inst.pip_dir().join("staging");
    let in_lock: HashSet<String> = lock.mods.iter().map(|m| m.name.to_lowercase()).collect();
    let (previously, mut view) = build_data_view(lock, &state, inst, &profile, opts.partial)?;

    // Fail fast before modifying any mod if a local archive needed for FOMOD
    // re-evaluation is missing on disk.
    for (index, m) in lock.mods.iter().enumerate() {
        if m.target != Target::Data || !m.enabled {
            continue;
        }
        view.earlier = lock.mods[..index]
            .iter()
            .filter(|e| e.target == Target::Data && e.enabled)
            .map(|e| inst.mods_dir.join(&e.name))
            .collect();
        let key = m.name.to_lowercase();
        if let Some(rec) = state.mods.get(&key)
            && mod_up_to_date(m, &state, inst)
            && check_fomod_staleness(m, rec, inst, &view) == FomodStaleness::NeedsReeval
        {
            for f in &m.files {
                if let Some(path) = &f.local {
                    let actual = crate::lock::archive_sha256(path)?;
                    if f.sha256.as_deref() != Some(actual.as_str()) {
                        bail!("local archive {} changed or has no digest; plan the pack again", path.display());
                    }
                }
            }
        }
    }

    for (index, m) in lock.mods.iter().enumerate() {
        let key = m.name.to_lowercase();
        view.earlier = lock.mods[..index]
            .iter()
            .filter(|m| m.target == Target::Data && m.enabled)
            .map(|m| inst.mods_dir.join(&m.name))
            .collect();
        if m.target == Target::Manual {
            if m.enabled {
                report.manual.push(ManualStep {
                    name: m.name.clone(),
                    steps: m.steps.clone().unwrap_or_default(),
                    link: m.nexus_mod.map(nexus_link),
                });
            }
            continue;
        }
        if !m.enabled {
            if m.target == Target::GameRoot {
                report.notes.push(format!("{} is disabled in the recipe; nothing put in the game folder", m.name));
            } else {
                report.notes.push(format!("{} is disabled in the recipe; skipped", m.name));
            }
            continue;
        }
        let rec = state.mods.get(&key);
        let fp = m.fingerprint();
        let mod_dir = inst.mods_dir.join(&m.name);
        let staleness = rec
            .map(|r| check_fomod_staleness(m, r, inst, &view))
            .unwrap_or(FomodStaleness::UpToDate { mark_tracked: false });
        let up_to_date = mod_up_to_date(m, &state, inst) && staleness != FomodStaleness::NeedsReeval;
        if up_to_date {
            if !opts.dry_run {
                if staleness == (FomodStaleness::UpToDate { mark_tracked: true })
                    && let Some(r) = state.mods.get_mut(&key)
                {
                    r.fomod_deps_tracked = true;
                }
                for f in &m.files {
                    if f.local.is_none()
                        && let Ok(cache) = cache_path(m, f, inst)
                        && let Some(hash) = cache_valid(f, &cache)
                    {
                        let archive = cache.join("archive").join(&f.file_name);
                        publish_download(m, f, inst, &cache, &archive, &hash)?;
                    }
                }
            }
            report.up_to_date.push(m.name.clone());
            continue;
        }
        if m.target == Target::Data
            && mod_dir.exists()
            && let Some(record) = rec
        {
            let unchanged = record
                .installed_digest
                .as_ref()
                .is_some_and(|expected| dir_fingerprint(&mod_dir).is_ok_and(|actual| actual == *expected));
            if !unchanged && !opts.allow_foreign() {
                bail!(
                    "mods\\{} is modified or its installed contents are unverified; back up your edits or pass --force/--replace-foreign to replace it (the old folder will be kept in .pip-mod-backups)",
                    m.name
                );
            }
        }
        let owned = state
            .owned_removed
            .get(&key)
            .is_some_and(|recorded| dir_fingerprint(&mod_dir).is_ok_and(|actual| actual == *recorded));
        let foreign = m.target == Target::Data && mod_dir.exists() && rec.is_none() && !owned;
        if foreign && !opts.allow_foreign() {
            bail!(
                "mods\\{} exists and was not installed by Pip; rename it, or pass --force to move it into the backup",
                m.name
            );
        }
        if opts.dry_run {
            let size: u64 = m.download_bytes();
            report.installed.push(format!(
                "{} ({} file(s), {}{})",
                m.name,
                m.files.len(),
                human(size),
                if m.target == Target::GameRoot { ", into the game folder" } else { "" }
            ));
            continue;
        }
        log(&format!("installing {}", m.name));
        let archives = fetch(m, inst, remote, &mut report, log)?;
        let staging = staging_root.join(&m.name);
        if staging.exists() {
            crate::paths::remove_dir_all_force(&staging)?;
        }
        fs::create_dir_all(&staging)?;
        match m.target {
            Target::Data => {
                let (out, fomod_deps) = install_data_mod(m, &archives, &staging, &view, &mut report)
                    .with_context(|| format!("installing {}", m.name))?;
                let ids: Vec<(u64, u64)> = m.files.iter().filter_map(|f| Some((m.nexus_mod?, f.file_id?))).collect();
                mo2::write_mod_meta(
                    &out,
                    m.nexus_mod,
                    m.version.as_deref(),
                    &ids,
                    m.files.first().map(|f| f.file_name.as_str()),
                    m.why.as_deref(),
                )?;
                let installed_digest = Some(dir_fingerprint(&out)?);
                fs::create_dir_all(&inst.mods_dir)?;
                fs::create_dir_all(inst.pip_dir())?;
                let physical_mods = fs::canonicalize(&inst.mods_dir)?;
                let backup_root = physical_mods.parent().map(|p| p.join(".pip-mod-backups"));
                let journal_data = serde_json::json!({"target": mod_dir, "backup_root": backup_root,
                    "previous_fingerprint": rec.map(|r| &r.fingerprint), "new_fingerprint": fp,
                    "instructions": "Inspect the target and backup root. Restore the previous folder to match state.json, or reconcile state manually; then remove this journal."});
                write_install_journal(&journal, &journal_data)?;
                let replaced = match replace_dir(&out, &mod_dir) {
                    Ok(replaced) => replaced,
                    Err(e) => {
                        if !e.needs_recovery {
                            fs::remove_file(&journal).ok();
                            return Err(e.err);
                        }
                        return Err(e
                            .err
                            .context(format!("replacement failed; if needed inspect {}", journal.display())));
                    }
                };
                test_failure("simulated-crash")?;
                state.mods.insert(
                    key.clone(),
                    ModRecord {
                        name: m.name.clone(),
                        fingerprint: fp,
                        target: m.target,
                        root_files: vec![],
                        root_file_hashes: BTreeMap::new(),
                        installed_digest,
                        fomod_deps,
                        fomod_deps_tracked: true,
                    },
                );
                state.owned_removed.remove(&key);
                let saved =
                    test_failure("after-swap").and_then(|_| test_failure("before-save")).and_then(|_| state.save(inst));
                if let Err(e) = saved {
                    let failed_aside = backup_root
                        .as_ref()
                        .map(|r| r.join(format!(".pip-failed-{}-{}", m.name, crate::paths::timestamp())));
                    let restore = (|| -> std::io::Result<()> {
                        if let Some(aside) = &failed_aside
                            && mod_dir.exists()
                        {
                            let _ = fs::create_dir_all(aside.parent().unwrap());
                            if fs::rename(&mod_dir, aside).is_err() {
                                crate::paths::remove_dir_all_force(&mod_dir)?;
                            }
                        } else if mod_dir.exists() {
                            crate::paths::remove_dir_all_force(&mod_dir)?;
                        }
                        if let Some(ref old) = replaced {
                            fs::rename(old, &mod_dir)?;
                        }
                        if let Some(aside) = &failed_aside
                            && aside.exists()
                        {
                            let _ = crate::paths::remove_dir_all_force(aside);
                        }
                        Ok(())
                    })();
                    if let Err(rollback) = restore {
                        bail!(
                            "{e:#}; rollback failed: {rollback}; previous folder: {}; repair before retrying",
                            replaced.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "none".into())
                        );
                    }
                    fs::remove_file(&journal).context("clearing completed rollback journal")?;
                    return Err(e);
                }
                fs::remove_file(&journal).context("clearing completed install journal")?;
                if let Some(b) = replaced {
                    report.notes.push(format!("{}: previous folder moved to {}", m.name, b.display()));
                }
            }
            Target::GameRoot => {
                let game = inst.game_path.clone().unwrap();
                fs::create_dir_all(inst.pip_dir())?;
                let rollback_dir = new_game_root_rollback_dir(inst);
                let other_root_files: HashSet<String> = state
                    .mods
                    .iter()
                    .filter(|(k, r)| *k != &key && r.target == Target::GameRoot)
                    .flat_map(|(_, r)| r.root_files.iter().map(|s| s.to_lowercase()))
                    .collect();
                let plan = match plan_game_root(
                    m,
                    &archives,
                    &staging,
                    &game,
                    &backup,
                    &rollback_dir,
                    rec,
                    &other_root_files,
                    &fp,
                ) {
                    Ok(p) => p,
                    Err(e) => {
                        crate::paths::remove_dir_all_force(&rollback_dir).ok();
                        crate::paths::remove_dir_all_force(&staging).ok();
                        return Err(e);
                    }
                };
                // Persist full intent (created, overwritten, removed, snapshots) BEFORE mutating `game`.
                let journal_val = serde_json::to_value(&plan.journal)?;
                if let Err(e) = write_install_journal(&journal, &journal_val) {
                    crate::paths::remove_dir_all_force(&rollback_dir).ok();
                    crate::paths::remove_dir_all_force(&staging).ok();
                    return Err(e);
                }
                let (files, root_file_hashes) = match execute_game_root(&plan) {
                    Ok(ok) => ok,
                    Err(copy_err) => {
                        crate::paths::remove_dir_all_force(&staging).ok();
                        if let Err(rb_err) = plan.journal.rollback() {
                            bail!(
                                "{copy_err:#}; game-root rollback failed: {rb_err:#}; rollback snapshots preserved at {}; inspect {} before retrying",
                                plan.journal.rollback_dir.display(),
                                journal.display()
                            );
                        }
                        fs::remove_file(&journal).context("clearing completed game-root rollback journal")?;
                        plan.journal.commit();
                        return Err(copy_err);
                    }
                };
                test_failure("simulated-crash")?;
                state.mods.insert(
                    key,
                    ModRecord {
                        name: m.name.clone(),
                        fingerprint: fp,
                        target: m.target,
                        root_files: files.clone(),
                        root_file_hashes,
                        installed_digest: None,
                        fomod_deps: BTreeMap::new(),
                        fomod_deps_tracked: true,
                    },
                );
                let saved =
                    test_failure("after-swap").and_then(|_| test_failure("before-save")).and_then(|_| state.save(inst));
                if let Err(e) = saved {
                    crate::paths::remove_dir_all_force(&staging).ok();
                    if let Err(rb_err) = plan.journal.rollback() {
                        bail!(
                            "{e:#}; game-root rollback failed: {rb_err:#}; rollback snapshots preserved at {}; inspect {} before retrying",
                            plan.journal.rollback_dir.display(),
                            journal.display()
                        );
                    }
                    fs::remove_file(&journal).context("clearing completed game-root rollback journal")?;
                    plan.journal.commit();
                    return Err(e);
                }
                test_failure("game-root-after-save")?;
                fs::remove_file(&journal).context("clearing completed install journal")?;
                plan.journal.commit();
                report.notes.extend(plan.notes);
                report.notes.push(format!("{}: {} file(s) copied into {}", m.name, files.len(), game.display()));
            }
            Target::Manual => unreachable!(),
        }
        crate::paths::remove_dir_all_force(&staging).ok();
        report.installed.push(m.name.clone());
    }

    if opts.dry_run {
        report.notes.push("dry run: nothing was downloaded or written; plugin order is computed on a real run".into());
        return Ok(report);
    }

    profile.backup(&backup.join("profile"))?;
    report.backup = Some(backup.clone());
    let data_mods: Vec<&LockedMod> = lock
        .mods
        .iter()
        .filter(|m| m.target == Target::Data && (m.enabled || inst.mods_dir.join(&m.name).is_dir()))
        .collect();
    let managed: Vec<(String, bool)> = data_mods.iter().map(|m| (m.name.clone(), m.enabled)).collect();
    for k in &previously {
        let removed_rec = state.mods.remove(k).unwrap();
        report.notes.push(format!("{}: no longer in the pack; disabled, folder kept", removed_rec.name));
        let mod_dir = inst.mods_dir.join(&removed_rec.name);
        if let Some(expected) = removed_rec.installed_digest
            && mod_dir.is_dir()
            && dir_fingerprint(&mod_dir).is_ok_and(|actual| actual == expected)
        {
            state.owned_removed.insert(k.clone(), expected);
        }
    }
    for (k, r) in &state.mods {
        if r.target == Target::GameRoot && !in_lock.contains(k) && !opts.partial {
            report
                .notes
                .push(format!("{}: no longer in the pack, but its game-folder files were left in place", r.name));
        }
    }
    let modlist = mo2::merge_modlist(&profile.modlist()?, &managed, &previously);
    profile.write_modlist(&modlist)?;
    update_plugins(inst, &profile, &modlist, &data_mods, &backup, &mut report)?;
    if !opts.partial {
        state.pack = Some(lock.pack.clone());
    }
    state.save(inst)?;
    crate::paths::remove_dir_all_force(&staging_root).ok();
    Ok(report)
}

#[derive(Debug, Serialize)]
pub struct HealthReport {
    pub profile: String,
    pub plugins: CheckReport,
    pub warnings: Vec<String>,
}

/// Read-only check of an instance: plugin masters and order, xNVSE.
pub fn health(inst: &Instance, profile: Option<&str>) -> Result<HealthReport> {
    State::load(inst)?;
    let profile = inst.profile(profile)?;
    let modlist = profile.modlist()?;
    let (infos, bad) = collect_plugins(inst, &modlist);
    let active = profile.active_plugins()?;
    let mut check = plugins::check(&active, &infos);
    check.unreadable.extend(bad);
    let mut warnings = Vec::new();
    if !inst.is_new_vegas() {
        warnings.push(format!("instance game is {:?}, not New Vegas", inst.game_name));
    }
    match &inst.game_path {
        Some(g) if crate::paths::child_ci(g, "nvse_loader.exe").is_none() => {
            warnings.push("xNVSE is not installed in the game folder (nvse_loader.exe missing)".into())
        }
        None => warnings.push("instance has no gamePath".into()),
        _ => {}
    }
    Ok(HealthReport { profile: profile.name, plugins: check, warnings })
}

/// Shorthand for `pipmod install`: one local archive as one mod.
pub fn single_archive_lock(
    archive: &Path,
    name: &str,
    fomod: BTreeMap<String, Vec<String>>,
    subdir: Option<String>,
) -> Result<Lock> {
    check_mod_folder_name(name)?;
    if let Some(ref s) = subdir {
        crate::paths::check_relative(s)?;
    }
    let meta = fs::metadata(archive).map_err(|_| anyhow!("{} not found", archive.display()))?;
    let p = archive.canonicalize()?;
    let file_name = p.file_name().unwrap().to_string_lossy().into_owned();
    Ok(Lock {
        format: 1,
        pack: String::new(),
        recipe_hash: String::new(),
        created: crate::paths::timestamp(),
        mods: vec![LockedMod {
            name: name.into(),
            target: Target::Data,
            enabled: true,
            nexus_mod: None,
            nexus_name: None,
            nexus_files: None,
            version: None,
            author: None,
            files: vec![crate::lock::LockedFile {
                file_id: None,
                display_name: file_name.clone(),
                file_name,
                version: None,
                size: Some(meta.len()),
                url: None,
                sha256: Some(crate::lock::archive_sha256(&p)?),
                local: Some(p),
            }],
            subdir,
            fomod,
            steps: None,
            why: None,
            warnings: vec![],
        }],
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::archive::tests::make_zip;
    use crate::lock::{plan, tests::FakeRemote};
    use crate::plugins::tests::write_plugin;

    fn plugin_bytes(master: bool, masters: &[&str]) -> Vec<u8> {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("p.esp");
        write_plugin(&p, master, masters);
        fs::read(p).unwrap()
    }

    /// A fake portable MO2 instance with a game folder and a Default profile.
    pub(crate) fn instance(root: &Path) -> Instance {
        let game = root.join("game");
        fs::create_dir_all(game.join("Data")).unwrap();
        fs::write(game.join("FalloutNV.exe"), b"exe").unwrap();
        write_plugin(&game.join("Data/FalloutNV.esm"), true, &[]);
        let inst = root.join("mo2");
        fs::create_dir_all(inst.join("profiles/Default")).unwrap();
        fs::write(inst.join("profiles/Default/modlist.txt"), "# x\n+User Mod\n*DLC: DeadMoney\n").unwrap();
        fs::write(inst.join("profiles/Default/plugins.txt"), "FalloutNV.esm\nUser.esp\n").unwrap();
        fs::write(inst.join("profiles/Default/loadorder.txt"), "FalloutNV.esm\nUser.esp\n").unwrap();
        write_plugin(&inst.join("mods/User Mod/User.esp"), false, &["FalloutNV.esm"]);
        fs::write(
            inst.join("ModOrganizer.ini"),
            format!(
                "[General]\ngameName=New Vegas\ngamePath=@ByteArray({})\nselected_profile=@ByteArray(Default)\n",
                game.display().to_string().replace('\\', "\\\\")
            ),
        )
        .unwrap();
        Instance::open(&inst).unwrap()
    }

    #[test]
    fn url_cache_separates_unknown_size_sources() {
        struct UrlRemote(std::cell::RefCell<Vec<String>>);
        impl Remote for UrlRemote {
            fn mod_info(&self, _: u64) -> Result<crate::nexus::ModInfo> {
                bail!("not used")
            }
            fn mod_files(&self, _: u64) -> Result<Vec<crate::nexus::NexusFile>> {
                bail!("not used")
            }
            fn fetch_nexus(&self, _: u64, _: u64, _: &Path, _: Option<u64>) -> Result<u64> {
                bail!("not used")
            }
            fn fetch_url(&self, url: &str, dest: &Path, _: Option<u64>) -> Result<u64> {
                self.0.borrow_mut().push(url.to_owned());
                let data = if url.contains("one.example") { b"first" } else { b"other" };
                fs::write(dest, data)?;
                Ok(data.len() as u64)
            }
        }
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let recipe = t.path().join("p.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='A'\nurl='https://one.example/same.zip'\n[[mod]]\nname='B'\nurl='https://two.example/same.zip'\n").unwrap();
        let remote = UrlRemote(Default::default());
        let (lock, _) = plan(&recipe, &remote).unwrap();
        let mut report = Report::default();
        for (m, expected) in lock.mods.iter().zip([b"first", b"other"]) {
            let paths = fetch(m, &inst, &remote, &mut report, &|_| {}).unwrap();
            assert_eq!(fs::read(&paths[0]).unwrap(), expected);
        }
        assert_eq!(remote.0.borrow().len(), 2);
    }

    #[test]
    fn up_to_date_mod_republishes_its_existing_cache() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let archive = t.path().join("m.zip");
        make_zip(&archive, &[("file.txt", b"data")]);
        let mut remote = FakeRemote::default();
        remote.add(1, "A", vec![(11, "A", "m.zip", Some(archive))]);
        let recipe = t.path().join("p.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='A'\nnexus=1\n").unwrap();
        let (lock, _) = plan(&recipe, &remote).unwrap();
        apply(&lock, &inst, &remote, &Options::default(), &|_| {}).unwrap();
        fs::remove_dir_all(&inst.downloads_dir).unwrap();
        let report = apply(&lock, &inst, &remote, &Options::default(), &|_| {}).unwrap();
        assert_eq!(report.up_to_date, vec!["A"]);
        assert!(inst.downloads_dir.join("m.zip").is_file());
        assert!(inst.downloads_dir.join("m.zip.meta").is_file());
        assert_eq!(*remote.fetched.borrow(), vec![11]);
    }

    #[test]
    fn existing_download_with_locked_digest_can_be_reused() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        fs::create_dir_all(&inst.downloads_dir).unwrap();
        let existing = inst.downloads_dir.join("same.zip");
        fs::write(&existing, b"first").unwrap();
        let a = t.path().join("a.zip");
        fs::write(&a, b"first").unwrap();
        let mut remote = FakeRemote::default();
        remote.add(1, "A", vec![(11, "A", "same.zip", Some(a))]);
        let recipe = t.path().join("p.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='A'\nnexus=1\n").unwrap();
        let (mut lock, _) = plan(&recipe, &remote).unwrap();
        lock.mods[0].files[0].sha256 = Some(crate::lock::archive_sha256(&existing).unwrap());
        assert!(archive_cached(&lock.mods[0], &lock.mods[0].files[0], &inst));
        let mut report = Report::default();
        let result = fetch(&lock.mods[0], &inst, &remote, &mut report, &|_| {}).unwrap();
        assert_eq!(fs::read(&result[0]).unwrap(), b"first");
        assert!(remote.fetched.borrow().is_empty());
    }

    #[test]
    fn downloads_are_visible_without_overwriting_foreign_collisions() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        fs::create_dir_all(&inst.downloads_dir).unwrap();
        fs::write(inst.downloads_dir.join("same.zip"), b"other").unwrap();
        fs::write(inst.downloads_dir.join("same.zip.meta"), b"foreign").unwrap();
        let a = t.path().join("a.zip");
        fs::write(&a, b"first").unwrap();
        let mut remote = FakeRemote::default();
        remote.add(1, "A", vec![(11, "A", "same.zip", Some(a))]);
        let recipe = t.path().join("p.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='A'\nnexus=1\n").unwrap();
        let (lock, _) = plan(&recipe, &remote).unwrap();
        let mut report = Report::default();
        fetch(&lock.mods[0], &inst, &remote, &mut report, &|_| {}).unwrap();
        assert_eq!(fs::read(inst.downloads_dir.join("same.zip")).unwrap(), b"other");
        assert_eq!(fs::read(inst.downloads_dir.join("same.zip.meta")).unwrap(), b"foreign");
        let archives: Vec<_> = fs::read_dir(&inst.downloads_dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "zip"))
            .collect();
        assert_eq!(archives.len(), 2);
        let published = archives.iter().find(|p| fs::read(p).unwrap() == b"first").unwrap();
        let published_meta = PathBuf::from(format!("{}.meta", published.display()));
        assert!(published_meta.is_file());
        fs::remove_file(&published_meta).unwrap();
        fetch(&lock.mods[0], &inst, &remote, &mut report, &|_| {}).unwrap();
        assert!(published_meta.is_file());
        assert_eq!(fs::read_dir(&inst.downloads_dir).unwrap().count(), 4);
        assert_eq!(*remote.fetched.borrow(), vec![11]);
    }

    #[test]
    fn cached_archive_same_size_tampering_is_detected() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a = t.path().join("a.zip");
        fs::write(&a, b"first").unwrap();
        let mut remote = FakeRemote::default();
        remote.add(1, "A", vec![(11, "A", "same.zip", Some(a))]);
        let recipe = t.path().join("p.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='A'\nnexus=1\n").unwrap();
        let (lock, _) = plan(&recipe, &remote).unwrap();
        let mut report = Report::default();
        let first = fetch(&lock.mods[0], &inst, &remote, &mut report, &|_| {}).unwrap();
        fs::write(&first[0], b"other").unwrap();
        let second = fetch(&lock.mods[0], &inst, &remote, &mut report, &|_| {}).unwrap();
        assert_eq!(fs::read(&second[0]).unwrap(), b"first");
        assert_eq!(*remote.fetched.borrow(), vec![11, 11]);
    }

    #[test]
    fn cached_archives_are_not_reused_for_a_different_source() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a = t.path().join("a.zip");
        let b = t.path().join("b.zip");
        fs::write(&a, b"first").unwrap();
        fs::write(&b, b"other").unwrap();
        let mut remote = FakeRemote::default();
        remote.add(1, "A", vec![(11, "A", "same.zip", Some(a))]);
        remote.add(2, "B", vec![(22, "B", "same.zip", Some(b))]);
        let recipe = t.path().join("p.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='A'\nnexus=1\n[[mod]]\nname='B'\nnexus=2\n").unwrap();
        let (lock, _) = plan(&recipe, &remote).unwrap();
        let mut report = Report::default();
        let first = fetch(&lock.mods[0], &inst, &remote, &mut report, &|_| {}).unwrap();
        assert_eq!(fs::read(&first[0]).unwrap(), b"first");
        let second = fetch(&lock.mods[1], &inst, &remote, &mut report, &|_| {}).unwrap();
        assert_eq!(fs::read(&second[0]).unwrap(), b"other");
        assert_eq!(*remote.fetched.borrow(), vec![11, 22]);
    }

    #[test]
    fn replanning_local_archive_records_digest_and_staleness() {
        let t = tempfile::tempdir().unwrap();
        let archive = t.path().join("local.zip");
        fs::write(&archive, b"first").unwrap();
        let recipe = t.path().join("p.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='A'\narchive='local.zip'\n").unwrap();
        let (lock, _) = plan(&recipe, &FakeRemote::default()).unwrap();
        assert!(!lock.is_stale(&recipe).unwrap());
        fs::write(&archive, b"other").unwrap();
        assert!(lock.is_stale(&recipe).unwrap());
        let (next, _) = plan(&recipe, &FakeRemote::default()).unwrap();
        assert_ne!(lock.mods[0].fingerprint(), next.mods[0].fingerprint());
        let mut legacy = next;
        legacy.mods[0].files[0].sha256 = None;
        assert!(legacy.is_stale(&recipe).unwrap());
    }

    #[test]
    fn replan_can_retain_a_missing_local_archive_for_unrelated_changes() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a = t.path().join("local.zip");
        make_zip(&a, &[("file.txt", b"local")]);
        let recipe = t.path().join("p.toml");
        let text = "[pack]\nname='P'\n[[mod]]\nname='A'\narchive='local.zip'\n[[mod]]\nname='B'\ntarget='manual'\nsteps='Do it'\n";
        fs::write(&recipe, text).unwrap();
        let (lock, _) = plan(&recipe, &FakeRemote::default()).unwrap();
        lock.save(&crate::lock::lock_path(&recipe)).unwrap();
        apply(&lock, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).unwrap();
        fs::remove_file(&a).unwrap();
        crate::recipe::set_enabled(&recipe, "B", false).unwrap();
        let (next, _) = plan(&recipe, &FakeRemote::default()).unwrap();
        let report = apply(&next, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).unwrap();
        assert_eq!(report.up_to_date, vec!["A"]);
    }

    #[test]
    fn missing_local_archive_does_not_block_an_already_installed_mod() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let archive = t.path().join("local.zip");
        make_zip(&archive, &[("file.txt", b"original")]);
        let recipe = t.path().join("p.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='A'\narchive='local.zip'\n").unwrap();
        let (lock, _) = plan(&recipe, &FakeRemote::default()).unwrap();
        apply(&lock, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).unwrap();
        fs::remove_file(&archive).unwrap();
        assert!(!lock.is_stale(&recipe).unwrap());
        let report = apply(&lock, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).unwrap();
        assert_eq!(report.up_to_date, vec!["A"]);
        fs::remove_dir_all(inst.mods_dir.join("A")).unwrap();
        assert!(apply(&lock, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).is_err());
    }

    #[test]
    fn installed_mod_does_not_hide_a_same_size_local_change() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let archive = t.path().join("local.zip");
        make_zip(&archive, &[("file.txt", b"original")]);
        let lock = single_archive_lock(&archive, "A", BTreeMap::new(), None).unwrap();
        apply(&lock, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).unwrap();
        let mut bytes = fs::read(&archive).unwrap();
        bytes[0] ^= 1;
        fs::write(&archive, bytes).unwrap();
        let result = apply(&lock, &inst, &FakeRemote::default(), &Options::default(), &|_| {});
        assert!(result.is_err());
        assert_eq!(fs::read(inst.mods_dir.join("A/file.txt")).unwrap(), b"original");
    }

    #[test]
    fn changed_local_archive_same_size_changes_fingerprint() {
        let t = tempfile::tempdir().unwrap();
        let archive = t.path().join("test.zip");
        fs::write(&archive, b"first").unwrap();
        let first = single_archive_lock(&archive, "Mod", BTreeMap::new(), None).unwrap();
        fs::write(&archive, b"other").unwrap();
        let second = single_archive_lock(&archive, "Mod", BTreeMap::new(), None).unwrap();
        assert_ne!(first.mods[0].fingerprint(), second.mods[0].fingerprint());
    }

    #[test]
    fn changed_local_archive_is_rejected_even_before_up_to_date_check() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let archive = t.path().join("test.zip");
        fs::write(&archive, b"first").unwrap();
        let lock = single_archive_lock(&archive, "Mod", BTreeMap::new(), None).unwrap();
        fs::write(&archive, b"other").unwrap();
        let result =
            apply(&lock, &inst, &FakeRemote::default(), &Options { dry_run: true, ..Default::default() }, &|_| {});
        assert!(result.is_err(), "modified local archive accepted");
    }

    #[test]
    fn new_mod_does_not_require_any_backup_directory() {
        let t = tempfile::tempdir().unwrap();
        let mods = t.path().join("mods");
        fs::create_dir(&mods).unwrap();
        fs::write(t.path().join(".pip-mod-backups"), b"not a directory").unwrap();
        let staged = t.path().join("staged");
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("new.txt"), b"new").unwrap();
        replace_dir(&staged, &mods.join("New")).unwrap();
        assert_eq!(fs::read(mods.join("New/new.txt")).unwrap(), b"new");
    }

    #[cfg(windows)]
    #[test]
    fn replacement_uses_physical_mods_parent_for_junction_backups() {
        let t = tempfile::tempdir().unwrap();
        let physical_parent = t.path().join("external");
        let physical_mods = physical_parent.join("mods");
        fs::create_dir_all(physical_mods.join("Example")).unwrap();
        fs::write(physical_mods.join("Example/old.txt"), b"old").unwrap();
        let junction = t.path().join("mods-link");
        let status = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&physical_mods)
            .status()
            .unwrap();
        assert!(status.success());
        let staged = t.path().join("staged");
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("new.txt"), b"new").unwrap();
        replace_dir(&staged, &junction.join("Example")).unwrap();
        assert!(physical_mods.join("Example/new.txt").is_file());
        assert!(!t.path().join(".pip-mod-backups").exists());
        assert!(physical_parent.join(".pip-mod-backups").is_dir());
        assert_eq!(fs::read_dir(&physical_mods).unwrap().count(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn backup_directory_junction_inside_mods_is_rejected() {
        let t = tempfile::tempdir().unwrap();
        let mods = t.path().join("mods");
        let target = mods.join("Example");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("old.txt"), b"old").unwrap();
        let exposed = mods.join("visible-backups");
        fs::create_dir(&exposed).unwrap();
        let junction = t.path().join(".pip-mod-backups");
        let status = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&exposed)
            .status()
            .unwrap();
        assert!(status.success());
        let staged = t.path().join("staged");
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("new.txt"), b"new").unwrap();
        assert!(replace_dir(&staged, &target).is_err());
        assert!(target.join("old.txt").is_file());
        assert_eq!(fs::read_dir(exposed).unwrap().count(), 0);
    }

    #[test]
    fn replaced_mod_backup_is_outside_mo2_mods_directory() {
        let t = tempfile::tempdir().unwrap();
        let mods = t.path().join("mods");
        let target = mods.join("Example");
        let staged = t.path().join("staged");
        fs::create_dir_all(&target).unwrap();
        fs::create_dir(&staged).unwrap();
        fs::write(target.join("old.txt"), b"old").unwrap();
        fs::write(staged.join("new.txt"), b"new").unwrap();
        replace_dir(&staged, &target).unwrap();
        assert_eq!(fs::read(target.join("new.txt")).unwrap(), b"new");
        assert_eq!(fs::read_dir(&mods).unwrap().count(), 1, "backup must not appear as an MO2 mod");
        let backup = fs::read_dir(t.path().join(".pip-mod-backups")).unwrap().next().unwrap().unwrap().path();
        assert_eq!(fs::read(backup.join("old.txt")).unwrap(), b"old");
    }

    #[test]
    fn failed_directory_replacement_preserves_previous_mod() {
        let t = tempfile::tempdir().unwrap();
        let target = t.path().join("existing");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("user-data.txt"), b"keep me").unwrap();
        assert!(replace_dir(&t.path().join("missing-staged"), &target).is_err());
        assert_eq!(fs::read(target.join("user-data.txt")).unwrap(), b"keep me");
    }

    #[test]
    fn single_archive_rejects_dot_folder_names() {
        let t = tempfile::tempdir().unwrap();
        let archive = t.path().join("test.zip");
        make_zip(&archive, &[("ok.txt", b"ok")]);
        for name in [".", ".."] {
            assert!(single_archive_lock(&archive, name, BTreeMap::new(), None).is_err(), "accepted {name:?}");
        }
        assert!(single_archive_lock(&archive, "Safe Name (1.0)", BTreeMap::new(), None).is_ok());
    }

    #[test]
    fn apply_rejects_untrusted_mod_folder_names_before_writing() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let archive = t.path().join("test.zip");
        make_zip(&archive, &[("ok.txt", b"ok")]);
        let mut lock = single_archive_lock(&archive, "Safe Name (1.0)", BTreeMap::new(), None).unwrap();
        for name in ["..", ".", "../escape", "nested/name", "C:\\escape", "\\\\server\\share", "/absolute"] {
            lock.mods[0].name = name.into();
            let result =
                apply(&lock, &inst, &FakeRemote::default(), &Options { dry_run: true, ..Default::default() }, &|_| {});
            assert!(result.is_err(), "accepted unsafe name {name:?}");
        }
        assert!(!inst.pip_dir().join("staging").exists());
    }

    #[test]
    fn end_to_end_install_is_idempotent() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let arch = t.path().join("archives");
        fs::create_dir_all(&arch).unwrap();

        let base_esm = plugin_bytes(true, &["FalloutNV.esm"]);
        let patch_esp = plugin_bytes(false, &["FalloutNV.esm", "Base.esm"]);
        make_zip(
            &arch.join("base.zip"),
            &[("Base Mod v1/Data/Base.esm", &base_esm), ("Base Mod v1/Data/Textures/a.dds", b"t")],
        );
        make_zip(&arch.join("base-ini.zip"), &[("Base.ini", b"ini")]);
        make_zip(&arch.join("patch.zip"), &[("Patch.esp", &patch_esp)]);
        make_zip(&arch.join("nvse.zip"), &[("xNVSE/nvse_loader.exe", b"loader"), ("xNVSE/nvse_1_4.dll", b"dll")]);
        let fomod_xml = r#"<config><moduleName>F</moduleName><installSteps><installStep name="S"><optionalFileGroups>
            <group name="Size" type="SelectExactlyOne"><plugins>
              <plugin name="Big"><description/><files><file source="big.txt" destination="size.txt"/></files><typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
              <plugin name="Small"><description/><files><file source="small.txt" destination="size.txt"/></files><typeDescriptor><type name="Recommended"/></typeDescriptor></plugin>
            </plugins></group></optionalFileGroups></installStep></installSteps></config>"#;
        make_zip(
            &arch.join("fomod.zip"),
            &[("fomod/ModuleConfig.xml", fomod_xml.as_bytes()), ("big.txt", b"big"), ("small.txt", b"small")],
        );

        let mut r = FakeRemote::default();
        r.add(
            1,
            "Base Mod",
            vec![
                (11, "Base Main", "base.zip", Some(arch.join("base.zip"))),
                (12, "Base INI", "base-ini.zip", Some(arch.join("base-ini.zip"))),
            ],
        );
        r.add(2, "Patch", vec![(21, "Patch", "patch.zip", Some(arch.join("patch.zip")))]);
        r.add(3, "xNVSE", vec![(31, "xNVSE", "nvse.zip", Some(arch.join("nvse.zip")))]);
        r.add(4, "Fomod Mod", vec![(41, "Fomod Mod", "fomod.zip", Some(arch.join("fomod.zip")))]);
        r.add(5, "4GB Patcher", vec![]);

        let recipe = t.path().join("pack.toml");
        fs::write(
            &recipe,
            r#"
            [pack]
            name = "Test Pack"
            [[mod]]
            name = "xNVSE"
            nexus = 3
            target = "game-root"
            why = "script extender"
            [[mod]]
            name = "4GB Patcher"
            nexus = 5
            target = "manual"
            steps = "Run FNVpatch.exe in the game folder."
            [[mod]]
            name = "Patch"
            nexus = 2
            why = "patch"
            [[mod]]
            name = "Base Mod"
            nexus = 1
            files = ["Base Main", "Base INI"]
            why = "base"
            [[mod]]
            name = "Fomod Mod"
            nexus = 4
            fomod = { "Size" = ["Big"] }
            why = "fomod"
            "#,
        )
        .unwrap();
        let (lock, _) = plan(&recipe, &r).unwrap();

        let dry = apply(&lock, &inst, &r, &Options { dry_run: true, ..Default::default() }, &|_| {}).unwrap();
        assert_eq!(dry.installed.len(), 4);
        assert!(r.fetched.borrow().is_empty());
        assert!(!inst.mods_dir.join("Base Mod").exists());

        let rep = apply(&lock, &inst, &r, &Options::default(), &|_| {}).unwrap();
        assert_eq!(rep.installed.len(), 4, "{rep:?}");
        assert_eq!(rep.manual.len(), 1);
        let base = inst.mods_dir.join("Base Mod");
        assert!(
            base.join("Base.esm").is_file() && base.join("Textures/a.dds").is_file() && base.join("Base.ini").is_file()
        );
        assert!(base.join("meta.ini").is_file());
        let base_lock = lock.mods.iter().find(|m| m.name == "Base Mod").unwrap();
        assert!(cache_path(base_lock, &base_lock.files[0], &inst).unwrap().join("archive/base.zip.meta").is_file());
        assert_eq!(fs::read_to_string(inst.mods_dir.join("Fomod Mod/size.txt")).unwrap(), "big");
        let game = inst.game_path.clone().unwrap();
        assert!(game.join("nvse_loader.exe").is_file());

        let profile = inst.profile(None).unwrap();
        let ml = profile.modlist().unwrap();
        let names: Vec<_> = ml.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Fomod Mod", "Base Mod", "Patch", "User Mod", "DLC: DeadMoney"]);
        assert_eq!(profile.active_plugins().unwrap(), vec!["FalloutNV.esm", "Base.esm", "User.esp", "Patch.esp"]);
        assert!(rep.check.as_ref().unwrap().is_clean(), "{:?}", rep.check);
        assert!(rep.backup.as_ref().unwrap().join("profile/modlist.txt").is_file());

        let again = apply(&lock, &inst, &r, &Options::default(), &|_| {}).unwrap();
        assert!(again.installed.is_empty());
        assert_eq!(again.up_to_date.len(), 4);
        assert_eq!(r.fetched.borrow().len(), 5, "second run must not download");

        let h = health(&inst, None).unwrap();
        assert!(h.plugins.is_clean() && h.warnings.is_empty(), "{h:?}");
    }

    #[test]
    fn installers_see_the_game_and_earlier_pack_mods_on_a_first_apply() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        write_plugin(&t.path().join("game/Data/Unticked.esm"), true, &["FalloutNV.esm"]);
        // A profile nothing has written yet: the game's own master counts as ticked.
        fs::write(inst.base_dir.join("profiles/Default/plugins.txt"), "").unwrap();

        let option = |name: &str, file: &str, state: &str| {
            format!(
                r#"<plugin name="{name}"><description/><files><file source="x.txt" destination="{name}.txt"/></files>
                <typeDescriptor><dependencyType><defaultType name="Optional"/><patterns><pattern>
                <dependencies><fileDependency file="{file}" state="{state}"/></dependencies><type name="Recommended"/>
                </pattern></patterns></dependencyType></typeDescriptor></plugin>"#
            )
        };
        let xml = format!(
            r#"<config><installSteps><installStep name="S"><optionalFileGroups><group name="G" type="SelectAny">
            <plugins order="Explicit">{}{}{}{}{}</plugins></group></optionalFileGroups></installStep></installSteps></config>"#,
            option("game", "FalloutNV.esm", "Active"),
            option("earlier", "Base.esm", "Active"),
            option("unticked", "Unticked.esm", "Inactive"),
            option("loose", "textures\\a.dds", "Active"),
            option("later", "Later.esp", "Active"),
        );
        let base = plugin_bytes(true, &["FalloutNV.esm"]);
        let later = plugin_bytes(false, &["FalloutNV.esm"]);
        let a = t.path().join("base.zip");
        make_zip(&a, &[("Base.esm", &base), ("textures/a.dds", b"t")]);
        let b = t.path().join("f.zip");
        make_zip(&b, &[("fomod/ModuleConfig.xml", xml.as_bytes()), ("x.txt", b"x")]);
        let c = t.path().join("later.zip");
        make_zip(&c, &[("Later.esp", &later)]);

        let mut lock = single_archive_lock(&a, "Base", BTreeMap::new(), None).unwrap();
        for (path, name) in [(&b, "Installer"), (&c, "Later")] {
            lock.mods.extend(single_archive_lock(path, name, BTreeMap::new(), None).unwrap().mods);
        }
        let r = apply(&lock, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).unwrap();
        assert_eq!(r.fomod[0].choices[0].selected, vec!["game", "earlier", "unticked", "loose"]);
    }

    #[test]
    fn ticks_the_installed_official_dlc() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        for dlc in ["HonestHearts.esm", "DeadMoney.esm"] {
            write_plugin(&t.path().join("game/Data").join(dlc), true, &["FalloutNV.esm"]);
        }
        let a = t.path().join("m.zip");
        make_zip(&a, &[("New.esp", &plugin_bytes(false, &["FalloutNV.esm", "DeadMoney.esm"]))]);
        let lock = single_archive_lock(&a, "New", BTreeMap::new(), None).unwrap();
        let opts = Options { partial: true, ..Default::default() };
        let rep = apply(&lock, &inst, &FakeRemote::default(), &opts, &|_| {}).unwrap();
        assert_eq!(
            inst.profile(None).unwrap().active_plugins().unwrap(),
            vec!["FalloutNV.esm", "DeadMoney.esm", "HonestHearts.esm", "User.esp", "New.esp"]
        );
        assert!(rep.notes.iter().any(|n| n == "ticked official DLC: DeadMoney.esm, HonestHearts.esm"), "{rep:?}");
        assert!(rep.check.as_ref().unwrap().is_clean(), "{:?}", rep.check);
        let again = apply(&lock, &inst, &FakeRemote::default(), &opts, &|_| {}).unwrap();
        assert!(!again.notes.iter().any(|n| n.contains("official DLC")), "{again:?}");
    }

    /// Every plugin in `loadorder.txt` carries the date MO2 would give it.
    fn assert_dated(inst: &Instance) {
        let profile = inst.profile(None).unwrap();
        let (infos, _) = collect_plugins(inst, &profile.modlist().unwrap());
        for (i, name) in profile.load_order().unwrap().iter().enumerate() {
            let path = &infos[&name.to_lowercase()].path;
            assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), plugins::file_time(i), "{name}");
        }
    }

    /// The real case: an author's master dated 1999 is older than the DLC, so
    /// MO2 puts it right after FalloutNV.esm unless the dates agree with the
    /// load order.
    #[test]
    fn dates_plugins_to_match_the_load_order_and_remembers_the_old_ones() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let dlc = t.path().join("game/Data/DeadMoney.esm");
        write_plugin(&dlc, true, &["FalloutNV.esm"]);
        let a = t.path().join("m.zip");
        make_zip(&a, &[("Old.esm", &plugin_bytes(true, &["FalloutNV.esm"]))]);
        let lock = single_archive_lock(&a, "Old", BTreeMap::new(), None).unwrap();
        // 1998-12-31, on a read-only file, as some archives unpack.
        let ancient = UNIX_EPOCH + std::time::Duration::from_secs(915_062_400);
        let user = inst.mods_dir.join("User Mod/User.esp");
        plugins::set_modified(&user, ancient).unwrap();
        let mut perms = fs::metadata(&user).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&user, perms.clone()).unwrap();

        let opts = Options { partial: true, ..Default::default() };
        let rep = apply(&lock, &inst, &FakeRemote::default(), &opts, &|_| {}).unwrap();
        assert_dated(&inst);
        assert!(fs::metadata(&dlc).unwrap().modified().unwrap() < fs::metadata(&user).unwrap().modified().unwrap());
        assert!(fs::metadata(&user).unwrap().permissions().readonly());
        let saved = fs::read_to_string(rep.backup.unwrap().join("plugin-dates.json")).unwrap();
        let saved: Vec<OldDate> = serde_json::from_str(&saved).unwrap();
        assert!(saved.iter().any(|d| d.path.ends_with("User.esp") && d.modified == 915_062_400), "{saved:?}");

        // Nothing moves the second time, so no new record and no note.
        let again = apply(&lock, &inst, &FakeRemote::default(), &opts, &|_| {}).unwrap();
        assert!(!again.notes.iter().any(|n| n.starts_with("dated ")), "{again:?}");
        assert!(!again.backup.unwrap().join("plugin-dates.json").exists());

        // Windows will not delete a read-only file.
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&user, perms).unwrap();
    }

    #[test]
    fn fix_order_repairs_the_order_without_touching_mods() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        write_plugin(&t.path().join("game/Data/DeadMoney.esm"), true, &["FalloutNV.esm"]);
        write_plugin(&inst.mods_dir.join("User Mod/Core.esm"), true, &["FalloutNV.esm", "DeadMoney.esm"]);
        write_plugin(&inst.mods_dir.join("User Mod/Spare.esp"), false, &["FalloutNV.esm"]);
        let profile = inst.profile(None).unwrap();
        // What MO2 leaves behind: the mod's master ahead of the DLC it needs.
        let wrong = ["FalloutNV.esm", "Core.esm", "DeadMoney.esm", "User.esp", "Spare.esp"].map(String::from);
        let ticked = ["FalloutNV.esm", "Core.esm", "DeadMoney.esm", "User.esp"].map(String::from);
        profile.write_plugins(&ticked, &wrong).unwrap();
        let modlist = fs::read_to_string(profile.modlist_path()).unwrap();
        assert!(!health(&inst, None).unwrap().plugins.misordered.is_empty());
        assert!(crate::view::plugins(&inst, None).unwrap().fixable);

        let rep = fix_order(&inst, &Options::default()).unwrap();
        assert!(!crate::view::plugins(&inst, None).unwrap().fixable);
        assert_eq!(
            profile.load_order().unwrap(),
            vec!["FalloutNV.esm", "DeadMoney.esm", "Core.esm", "User.esp", "Spare.esp"]
        );
        // Ticks stay as they were; mods are not switched.
        assert_eq!(profile.active_plugins().unwrap(), vec!["FalloutNV.esm", "DeadMoney.esm", "Core.esm", "User.esp"]);
        assert_eq!(fs::read_to_string(profile.modlist_path()).unwrap(), modlist);
        assert_dated(&inst);
        assert!(health(&inst, None).unwrap().plugins.is_clean());
        let old = fs::read_to_string(rep.backup.unwrap().join("profile/loadorder.txt")).unwrap();
        assert!(old.contains("Core.esm\r\nDeadMoney.esm"), "{old}");
    }

    #[test]
    fn interrupted_swap_is_not_silently_accepted_on_retry() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a = t.path().join("m.zip");
        make_zip(&a, &[("file.txt", b"old")]);
        let old = single_archive_lock(&a, "Managed", BTreeMap::new(), None).unwrap();
        apply(&old, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).unwrap();
        fs::copy(&a, t.path().join("old.zip")).unwrap();
        make_zip(&a, &[("file.txt", b"new")]);
        let new = single_archive_lock(&a, "Managed", BTreeMap::new(), None).unwrap();
        FAIL_AT.with(|f| f.set("simulated-crash"));
        assert!(apply(&new, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).is_err());
        FAIL_AT.with(|f| f.set(""));
        assert!(State::load(&inst).is_err(), "views must not trust state during interrupted swap");
        fs::copy(t.path().join("old.zip"), &a).unwrap();
        let err = apply(&old, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).unwrap_err();
        assert!(format!("{err:#}").contains("interrupted"));
    }

    #[test]
    fn failed_post_swap_restores_files_and_previous_state() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a = t.path().join("m.zip");
        make_zip(&a, &[("file.txt", b"old")]);
        let old = single_archive_lock(&a, "Managed", BTreeMap::new(), None).unwrap();
        apply(&old, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).unwrap();
        let state_before = fs::read(State::path(&inst)).unwrap();
        make_zip(&a, &[("file.txt", b"new")]);
        let new = single_archive_lock(&a, "Managed", BTreeMap::new(), None).unwrap();
        for point in ["after-swap", "before-save", "state-save"] {
            FAIL_AT.with(|f| f.set(point));
            let result = apply(&new, &inst, &FakeRemote::default(), &Options::default(), &|_| {});
            FAIL_AT.with(|f| f.set(""));
            assert!(result.is_err(), "{point}");
            assert_eq!(fs::read(inst.mods_dir.join("Managed/file.txt")).unwrap(), b"old", "{point}");
            assert_eq!(fs::read(State::path(&inst)).unwrap(), state_before, "{point}");
        }
    }

    #[test]
    fn failed_restore_keeps_original_backup_and_recovery_journal() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a = t.path().join("m.zip");
        make_zip(&a, &[("new.txt", b"new")]);
        let lock = single_archive_lock(&a, "User Mod", BTreeMap::new(), None).unwrap();
        let opts = Options { force: true, ..Default::default() };
        FAIL_AT.with(|f| f.set("rename-and-rollback"));
        let result = apply(&lock, &inst, &FakeRemote::default(), &opts, &|_| {});
        FAIL_AT.with(|f| f.set(""));
        let err = format!("{:#}", result.unwrap_err());
        assert!(err.contains("old folder remains at"), "{err}");
        assert!(inst.pip_dir().join("pending-mod-install.json").is_file());
        let backup_root = inst.mods_dir.canonicalize().unwrap().parent().unwrap().join(".pip-mod-backups");
        let saved = fs::read_dir(backup_root).unwrap().next().unwrap().unwrap().path();
        assert!(saved.join("User.esp").is_file());
        assert!(State::load(&inst).is_err());
    }

    #[test]
    fn forced_foreign_mod_survives_final_rename_failure() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a = t.path().join("m.zip");
        make_zip(&a, &[("new.txt", b"new")]);
        let lock = single_archive_lock(&a, "User Mod", BTreeMap::new(), None).unwrap();
        let opts = Options { force: true, ..Default::default() };
        FAIL_AT.with(|f| f.set("final-rename"));
        let result = apply(&lock, &inst, &FakeRemote::default(), &opts, &|_| {});
        FAIL_AT.with(|f| f.set(""));
        assert!(result.is_err());
        assert!(inst.mods_dir.join("User Mod/User.esp").is_file());
        assert!(!inst.pip_dir().join("pending-mod-install.json").exists());
    }

    #[test]
    fn forced_foreign_mod_survives_candidate_copy_failure() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a = t.path().join("m.zip");
        make_zip(&a, &[("new.txt", b"new")]);
        let lock = single_archive_lock(&a, "User Mod", BTreeMap::new(), None).unwrap();
        let opts = Options { force: true, ..Default::default() };
        FAIL_AT.with(|f| f.set("candidate-copy"));
        let result = apply(&lock, &inst, &FakeRemote::default(), &opts, &|_| {});
        FAIL_AT.with(|f| f.set(""));
        assert!(result.is_err());
        assert!(inst.mods_dir.join("User Mod/User.esp").is_file());
        assert!(!inst.mods_dir.join("User Mod/new.txt").exists());
    }

    #[test]
    fn refuses_foreign_mod_folder_without_force() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a = t.path().join("m.zip");
        make_zip(&a, &[("x.esp", &plugin_bytes(false, &["FalloutNV.esm"]))]);
        let lock = single_archive_lock(&a, "User Mod", BTreeMap::new(), None).unwrap();
        let r = FakeRemote::default();
        let err =
            apply(&lock, &inst, &r, &Options { partial: true, ..Default::default() }, &|_| {}).unwrap_err().to_string();
        assert!(err.contains("not installed by Pip"), "{err}");
        let rep =
            apply(&lock, &inst, &r, &Options { partial: true, force: true, ..Default::default() }, &|_| {}).unwrap();
        assert!(rep.notes.iter().any(|n| n.contains("moved to")));
        assert!(inst.mods_dir.join("User Mod/x.esp").is_file());
    }

    #[test]
    fn disabled_game_root_archive_changes_do_not_stale_lock() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("disabled.zip");
        fs::write(&a, b"first").unwrap();
        let recipe = t.path().join("p.toml");
        fs::write(
            &recipe,
            "[pack]\nname='P'\n[[mod]]\nname='Disabled'\narchive='disabled.zip'\ntarget='game-root'\nenabled=false\n",
        )
        .unwrap();
        let (lock, _) = plan(&recipe, &FakeRemote::default()).unwrap();
        fs::write(&a, b"other").unwrap();
        assert!(!lock.is_stale(&recipe).unwrap());
    }

    #[test]
    fn disabled_game_root_does_not_require_a_local_archive_or_game_path() {
        let t = tempfile::tempdir().unwrap();
        let mut inst = instance(t.path());
        inst.game_path = None;
        let a = t.path().join("nvse.zip");
        make_zip(&a, &[("nvse_loader.exe", b"loader")]);
        let mut lock = single_archive_lock(&a, "Disabled", BTreeMap::new(), None).unwrap();
        lock.mods[0].target = Target::GameRoot;
        lock.mods[0].enabled = false;
        fs::remove_file(a).unwrap();
        let report = apply(&lock, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).unwrap();
        assert!(report.installed.is_empty());
    }

    #[test]
    fn disabled_game_root_mod_touches_nothing() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a = t.path().join("nvse.zip");
        make_zip(&a, &[("nvse_loader.exe", b"loader")]);
        let mut r = FakeRemote::default();
        r.add(3, "xNVSE", vec![(31, "xNVSE", "nvse.zip", Some(a))]);
        let recipe = t.path().join("pack.toml");
        fs::write(
            &recipe,
            "[pack]\nname = \"P\"\n[[mod]]\nname = \"xNVSE\"\nnexus = 3\ntarget = \"game-root\"\nenabled = false\nwhy = \"x\"\n",
        )
        .unwrap();
        let (lock, _) = plan(&recipe, &r).unwrap();
        let rep = apply(&lock, &inst, &r, &Options::default(), &|_| {}).unwrap();
        assert!(rep.installed.is_empty() && rep.notes.iter().any(|n| n.contains("disabled")), "{rep:?}");
        assert!(r.fetched.borrow().is_empty());
        assert!(!inst.game_path.clone().unwrap().join("nvse_loader.exe").exists());
    }

    #[test]
    fn refuses_other_games_even_with_force() {
        let t = tempfile::tempdir().unwrap();
        let mut inst = instance(t.path());
        inst.game_name = Some("Skyrim Special Edition".into());
        let a = t.path().join("m.zip");
        make_zip(&a, &[("x.esp", &plugin_bytes(false, &["FalloutNV.esm"]))]);
        let lock = single_archive_lock(&a, "Some Mod", BTreeMap::new(), None).unwrap();
        for force in [false, true] {
            let opts = Options { partial: true, force, ..Default::default() };
            let err = apply(&lock, &inst, &FakeRemote::default(), &opts, &|_| {}).unwrap_err().to_string();
            assert!(err.contains("not New Vegas"), "{err}");
        }
        assert!(!inst.mods_dir.join("Some Mod").exists());
    }

    #[test]
    fn fix_order_and_health_refuse_interrupted_swap_journal() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a = t.path().join("m.zip");
        make_zip(&a, &[("a.esp", &plugin_bytes(false, &["FalloutNV.esm"]))]);
        let lock = single_archive_lock(&a, "Broken", BTreeMap::new(), None).unwrap();
        FAIL_AT.with(|f| f.set("simulated-crash"));
        assert!(apply(&lock, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).is_err());
        FAIL_AT.with(|f| f.set(""));
        assert!(inst.pip_dir().join("pending-mod-install.json").is_file());

        let profile = inst.profile(None).unwrap();
        let plugins_before = fs::read(profile.dir.join("plugins.txt")).unwrap();
        let order_before = fs::read(profile.dir.join("loadorder.txt")).unwrap();

        for opts in [Options::default(), Options { dry_run: true, ..Default::default() }] {
            let err = format!("{:#}", fix_order(&inst, &opts).unwrap_err());
            assert!(err.contains("interrupted mod installation"), "{err}");
        }
        let err = format!("{:#}", health(&inst, None).unwrap_err());
        assert!(err.contains("interrupted mod installation"), "{err}");
        assert_eq!(fs::read(profile.dir.join("plugins.txt")).unwrap(), plugins_before);
        assert_eq!(fs::read(profile.dir.join("loadorder.txt")).unwrap(), order_before);
    }

    #[test]
    fn new_mod_failure_before_swap_removes_recovery_journal() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a = t.path().join("m.zip");
        make_zip(&a, &[("file.txt", b"hello")]);
        let lock = single_archive_lock(&a, "BrandNew", BTreeMap::new(), None).unwrap();

        for point in ["candidate-copy", "final-rename"] {
            FAIL_AT.with(|f| f.set(point));
            let err = apply(&lock, &inst, &FakeRemote::default(), &Options::default(), &|_| {});
            FAIL_AT.with(|f| f.set(""));
            assert!(err.is_err(), "{point}");
            assert!(!inst.mods_dir.join("BrandNew").exists(), "{point}");
            assert!(!inst.pip_dir().join("pending-mod-install.json").exists(), "{point}");
            assert!(State::load(&inst).is_ok(), "{point}");
        }
        apply(&lock, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).unwrap();
        assert!(inst.mods_dir.join("BrandNew/file.txt").is_file());
    }

    #[test]
    fn apply_rejects_traversal_subdir_in_lock() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a = t.path().join("nvse.zip");
        make_zip(&a, &[("nvse_loader.exe", b"loader")]);
        for target in [Target::GameRoot, Target::Data] {
            let mut lock = single_archive_lock(&a, "EscapeMod", BTreeMap::new(), None).unwrap();
            lock.mods[0].target = target;
            lock.mods[0].subdir = Some("../outside".into());
            let err =
                format!("{:#}", apply(&lock, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).unwrap_err());
            assert!(err.contains("unsafe path"), "{err}");
        }
        assert!(!inst.mods_dir.join("EscapeMod").exists());
        assert!(!inst.game_path.unwrap().join("nvse_loader.exe").exists());
    }

    #[test]
    fn disabled_manual_and_data_mods_are_skipped_and_mixed_fomod_plus_data_works() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let arch = t.path().join("arch");
        fs::create_dir_all(&arch).unwrap();
        let xml = r#"<config><installSteps><installStep name="S"><optionalFileGroups>
          <group name="Opt" type="SelectExactlyOne"><plugins>
            <plugin name="Pick"><description/><files><file source="pick.txt"/></files><typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
          </plugins></group>
        </optionalFileGroups></installStep></installSteps></config>"#;
        make_zip(&arch.join("fomod.zip"), &[("fomod/ModuleConfig.xml", xml.as_bytes()), ("pick.txt", b"one")]);
        make_zip(&arch.join("ini.zip"), &[("extra.ini", b"two")]);
        make_zip(&arch.join("disabled.zip"), &[("no.txt", b"no")]);

        let mut remote = FakeRemote::default();
        remote.add(
            1,
            "Combo",
            vec![
                (11, "Main", "fomod.zip", Some(arch.join("fomod.zip"))),
                (12, "INI", "ini.zip", Some(arch.join("ini.zip"))),
            ],
        );
        remote.add(2, "DisabledData", vec![(21, "Off", "disabled.zip", Some(arch.join("disabled.zip")))]);

        let recipe = t.path().join("p.toml");
        fs::write(
            &recipe,
            r#"
            [pack]
            name = "P"
            [[mod]]
            name = "Combo"
            nexus = 1
            files = ["Main", "INI"]
            fomod = { "Opt" = ["Pick"] }
            [[mod]]
            name = "OffData"
            nexus = 2
            enabled = false
            [[mod]]
            name = "OffManual"
            target = "manual"
            steps = "Should stay hidden"
            enabled = false
            "#,
        )
        .unwrap();
        let (lock, _) = plan(&recipe, &remote).unwrap();
        let rep = apply(&lock, &inst, &remote, &Options::default(), &|_| {}).unwrap();
        assert!(rep.manual.is_empty());
        assert_eq!(rep.installed, vec!["Combo"]);
        assert!(!inst.mods_dir.join("OffData").exists());
        assert!(inst.mods_dir.join("Combo/pick.txt").is_file());
        assert!(inst.mods_dir.join("Combo/extra.ini").is_file());
    }

    #[test]
    fn readonly_mod_rollback_and_game_root_overlap_backup_work() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let game = inst.game_path.clone().unwrap();
        fs::write(game.join("shared.dll"), b"original").unwrap();

        let ro_zip = t.path().join("ro.zip");
        make_zip(&ro_zip, &[("a.txt", b"old")]);
        let old_lock = single_archive_lock(&ro_zip, "RO", BTreeMap::new(), None).unwrap();
        apply(&old_lock, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).unwrap();
        let installed_file = inst.mods_dir.join("RO/a.txt");
        let mut perms = fs::metadata(&installed_file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&installed_file, perms).unwrap();

        make_zip(&ro_zip, &[("a.txt", b"new")]);
        let new_lock = single_archive_lock(&ro_zip, "RO", BTreeMap::new(), None).unwrap();
        FAIL_AT.with(|f| f.set("after-swap"));
        assert!(apply(&new_lock, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).is_err());
        FAIL_AT.with(|f| f.set(""));
        assert_eq!(fs::read(&installed_file).unwrap(), b"old");

        // Overlapping files across two archives in one game-root mod preserve original game backup.
        let gr1 = t.path().join("gr1.zip");
        let gr2 = t.path().join("gr2.zip");
        make_zip(&gr1, &[("shared.dll", b"v1")]);
        make_zip(&gr2, &[("shared.dll", b"v2")]);
        let mut remote = FakeRemote::default();
        remote.add(9, "GR", vec![(91, "One", "gr1.zip", Some(gr1)), (92, "Two", "gr2.zip", Some(gr2))]);
        let recipe = t.path().join("gr.toml");
        fs::write(&recipe, "[pack]\nname='G'\n[[mod]]\nname='GR'\nnexus=9\ntarget='game-root'\nfiles=['One','Two']\n")
            .unwrap();
        let (glock, _) = plan(&recipe, &remote).unwrap();
        let grep = apply(&glock, &inst, &remote, &Options::default(), &|_| {}).unwrap();
        assert_eq!(fs::read(game.join("shared.dll")).unwrap(), b"v2");
        assert_eq!(fs::read(grep.backup.unwrap().join("game-root/shared.dll")).unwrap(), b"original");
    }

    #[test]
    fn failed_game_root_upgrade_restores_previous_files_instead_of_deleting_them() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let game = inst.game_path.clone().unwrap();

        let v1_zip = t.path().join("nvse-v1.zip");
        make_zip(&v1_zip, &[("nvse_loader.exe", b"loader-v1"), ("nvse_1_4.dll", b"dll-v1")]);
        let v2_part1 = t.path().join("nvse-v2-part1.zip");
        make_zip(&v2_part1, &[("nvse_loader.exe", b"loader-v2"), ("new_extra.dll", b"extra-v2")]);
        let v2_part2_bad = t.path().join("nvse-v2-part2.zip");
        // Second archive fails extraction (symlink entry rejected by zip extractor)
        {
            let f = fs::File::create(&v2_part2_bad).unwrap();
            let mut w = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            w.add_symlink("bad_link", "..", opts).unwrap();
            w.finish().unwrap();
        }

        let mut r1 = FakeRemote::default();
        r1.add(3, "xNVSE", vec![(31, "v1", "nvse-v1.zip", Some(v1_zip))]);
        let recipe = t.path().join("pack.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='xNVSE'\nnexus=3\ntarget='game-root'\n").unwrap();
        let (lock1, _) = plan(&recipe, &r1).unwrap();
        apply(&lock1, &inst, &r1, &Options::default(), &|_| {}).unwrap();
        assert_eq!(fs::read(game.join("nvse_loader.exe")).unwrap(), b"loader-v1");
        assert_eq!(fs::read(game.join("nvse_1_4.dll")).unwrap(), b"dll-v1");

        // Upgrade to v2 where archive 1 overwrites nvse_loader.exe and adds new_extra.dll,
        // then archive 2 fails extraction.
        let mut r2 = FakeRemote::default();
        r2.add(
            3,
            "xNVSE",
            vec![
                (32, "Part1", "nvse-v2-part1.zip", Some(v2_part1)),
                (33, "Part2", "nvse-v2-part2.zip", Some(v2_part2_bad)),
            ],
        );
        fs::write(
            &recipe,
            "[pack]\nname='P'\n[[mod]]\nname='xNVSE'\nnexus=3\ntarget='game-root'\nfiles=['Part1','Part2']\n",
        )
        .unwrap();
        let (lock2, _) = plan(&recipe, &r2).unwrap();
        assert!(apply(&lock2, &inst, &r2, &Options::default(), &|_| {}).is_err());

        // Previous working files must be restored, and newly added v2 files removed.
        assert_eq!(fs::read(game.join("nvse_loader.exe")).unwrap(), b"loader-v1");
        assert_eq!(fs::read(game.join("nvse_1_4.dll")).unwrap(), b"dll-v1");
        assert!(!game.join("new_extra.dll").exists());

        // If state.save fails after game-root copy succeeds, game folder must also roll back.
        let v3_zip = t.path().join("nvse-v3.zip");
        make_zip(&v3_zip, &[("nvse_loader.exe", b"loader-v3"), ("brand_new.dll", b"v3")]);
        let mut r3 = FakeRemote::default();
        r3.add(3, "xNVSE", vec![(34, "v3", "nvse-v3.zip", Some(v3_zip))]);
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='xNVSE'\nnexus=3\ntarget='game-root'\n").unwrap();
        let (lock3, _) = plan(&recipe, &r3).unwrap();
        FAIL_AT.with(|f| f.set("state-save"));
        let res = apply(&lock3, &inst, &r3, &Options::default(), &|_| {});
        FAIL_AT.with(|f| f.set(""));
        assert!(res.is_err());
        assert_eq!(fs::read(game.join("nvse_loader.exe")).unwrap(), b"loader-v1");
        assert!(!game.join("brand_new.dll").exists());

        // If a previously installed game-root file goes missing from disk, apply reinstalls it.
        fs::remove_file(game.join("nvse_loader.exe")).unwrap();
        let rep = apply(&lock1, &inst, &r1, &Options::default(), &|_| {}).unwrap();
        assert_eq!(rep.installed, vec!["xNVSE"]);
        assert_eq!(fs::read(game.join("nvse_loader.exe")).unwrap(), b"loader-v1");
    }

    #[test]
    fn readding_a_previously_removed_pip_mod_succeeds_without_force() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a_zip = t.path().join("a.zip");
        let b_zip = t.path().join("b.zip");
        make_zip(&a_zip, &[("a.txt", b"a-v1")]);
        make_zip(&b_zip, &[("b.txt", b"b-v1")]);

        let mut r = FakeRemote::default();
        r.add(1, "Mod A", vec![(11, "A", "a.zip", Some(a_zip))]);
        r.add(2, "Mod B", vec![(21, "B", "b.zip", Some(b_zip))]);

        let pack_a = t.path().join("pack-a.toml");
        fs::write(&pack_a, "[pack]\nname='Pack A'\n[[mod]]\nname='Mod A'\nnexus=1\n").unwrap();
        let pack_b = t.path().join("pack-b.toml");
        fs::write(&pack_b, "[pack]\nname='Pack B'\n[[mod]]\nname='Mod B'\nnexus=2\n").unwrap();

        let (lock_a, _) = plan(&pack_a, &r).unwrap();
        let (lock_b, _) = plan(&pack_b, &r).unwrap();

        // Install Pack A, switch to Pack B (disabling Mod A while keeping its folder),
        // then switch back to Pack A without --force.
        apply(&lock_a, &inst, &r, &Options::default(), &|_| {}).unwrap();
        apply(&lock_b, &inst, &r, &Options::default(), &|_| {}).unwrap();
        assert!(inst.mods_dir.join("Mod A").is_dir());

        let rep = apply(&lock_a, &inst, &r, &Options::default(), &|_| {}).unwrap();
        assert_eq!(rep.installed, vec!["Mod A"]);
        assert!(inst.mods_dir.join("Mod A/a.txt").is_file());
    }

    #[test]
    fn fomod_does_not_see_a_mod_being_disabled_in_the_same_apply() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a_esp = plugin_bytes(true, &["FalloutNV.esm"]);
        let a_zip = t.path().join("a.zip");
        make_zip(&a_zip, &[("ModA.esm", &a_esp)]);

        let xml = r#"<config><installSteps><installStep name="S"><optionalFileGroups><group name="Patch" type="SelectAny">
            <plugins order="Explicit">
              <plugin name="For ModA"><description/><files><file source="patch.esp" destination="PatchForA.esp"/></files>
                <typeDescriptor><dependencyType><defaultType name="Optional"/><patterns><pattern>
                  <dependencies><fileDependency file="ModA.esm" state="Active"/></dependencies><type name="Recommended"/>
                </pattern></patterns></dependencyType></typeDescriptor>
              </plugin>
            </plugins></group></optionalFileGroups></installStep></installSteps></config>"#;
        let patch_esp = plugin_bytes(false, &["FalloutNV.esm", "ModA.esm"]);
        let b_zip = t.path().join("b.zip");
        make_zip(&b_zip, &[("fomod/ModuleConfig.xml", xml.as_bytes()), ("patch.esp", &patch_esp)]);

        let mut r = FakeRemote::default();
        r.add(1, "ModA", vec![(11, "ModA", "a.zip", Some(a_zip))]);
        r.add(2, "ModB", vec![(21, "ModB", "b.zip", Some(b_zip))]);

        // Run 1: install and enable ModA.
        let recipe = t.path().join("pack.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='ModA'\nnexus=1\n").unwrap();
        let (lock1, _) = plan(&recipe, &r).unwrap();
        apply(&lock1, &inst, &r, &Options::default(), &|_| {}).unwrap();

        // Run 2: disable ModA and add FOMOD ModB in the same apply.
        fs::write(
            &recipe,
            "[pack]\nname='P'\n[[mod]]\nname='ModA'\nnexus=1\nenabled=false\n[[mod]]\nname='ModB'\nnexus=2\n",
        )
        .unwrap();
        let (lock2, _) = plan(&recipe, &r).unwrap();
        let rep = apply(&lock2, &inst, &r, &Options::default(), &|_| {}).unwrap();
        assert!(rep.fomod[0].choices[0].selected.is_empty(), "FOMOD saw disabled ModA as Active: {:?}", rep.fomod);
        assert!(!inst.mods_dir.join("ModB/PatchForA.esp").exists());
        assert!(rep.check.as_ref().unwrap().is_clean(), "{:?}", rep.check);
    }

    #[test]
    fn game_root_crash_journal_and_rollback_failure_preserve_snapshots() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let game = inst.game_path.clone().unwrap();

        let v1_zip = t.path().join("nvse-v1.zip");
        make_zip(&v1_zip, &[("nvse_loader.exe", b"loader-v1")]);
        let mut r1 = FakeRemote::default();
        r1.add(3, "xNVSE", vec![(31, "v1", "nvse-v1.zip", Some(v1_zip))]);
        let recipe = t.path().join("pack.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='xNVSE'\nnexus=3\ntarget='game-root'\n").unwrap();
        let (lock1, _) = plan(&recipe, &r1).unwrap();
        apply(&lock1, &inst, &r1, &Options::default(), &|_| {}).unwrap();
        assert_eq!(fs::read(game.join("nvse_loader.exe")).unwrap(), b"loader-v1");

        // Simulated crash after copying v2 into the game folder must leave a pending journal
        // and rollback snapshots, blocking subsequent runs until manually reconciled.
        let v2_zip = t.path().join("nvse-v2.zip");
        make_zip(&v2_zip, &[("nvse_loader.exe", b"loader-v2")]);
        let mut r2 = FakeRemote::default();
        r2.add(3, "xNVSE", vec![(32, "v2", "nvse-v2.zip", Some(v2_zip))]);
        let (lock2, _) = plan(&recipe, &r2).unwrap();
        FAIL_AT.with(|f| f.set("simulated-crash"));
        let crash_res = apply(&lock2, &inst, &r2, &Options::default(), &|_| {});
        FAIL_AT.with(|f| f.set(""));
        assert!(crash_res.is_err());

        let journal = inst.pip_dir().join("pending-mod-install.json");
        assert!(journal.exists(), "game-root install must create a crash-recovery journal");
        let jtext = fs::read_to_string(&journal).unwrap();
        let jval: serde_json::Value = serde_json::from_str(&jtext).unwrap();
        let rb_dir = PathBuf::from(jval["rollback_dir"].as_str().expect("journal should record rollback_dir"));
        assert_eq!(fs::read(rb_dir.join("nvse_loader.exe")).unwrap(), b"loader-v1");

        let blocked = apply(&lock2, &inst, &r2, &Options::default(), &|_| {}).unwrap_err().to_string();
        assert!(blocked.contains("manual recovery"), "{blocked}");

        // Clean up simulated crash manually and restore v1.
        fs::copy(rb_dir.join("nvse_loader.exe"), game.join("nvse_loader.exe")).unwrap();
        fs::remove_file(&journal).unwrap();
        crate::paths::remove_dir_all_force(&rb_dir).unwrap();

        // If state.save fails AND rollback itself fails, Pip must surface the rollback error,
        // keep the pending journal, and preserve rollback snapshots outside staging.
        let v3_zip = t.path().join("nvse-v3.zip");
        make_zip(&v3_zip, &[("nvse_loader.exe", b"loader-v3")]);
        let mut r3 = FakeRemote::default();
        r3.add(3, "xNVSE", vec![(33, "v3", "nvse-v3.zip", Some(v3_zip))]);
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='xNVSE'\nnexus=3\ntarget='game-root'\n").unwrap();
        let (lock3, _) = plan(&recipe, &r3).unwrap();
        FAIL_AT.with(|f| f.set("state-save,game-root-rollback"));
        let err = apply(&lock3, &inst, &r3, &Options::default(), &|_| {}).unwrap_err().to_string();
        FAIL_AT.with(|f| f.set(""));
        assert!(err.contains("rollback"), "expected rollback error to be surfaced: {err}");
        assert!(journal.exists(), "journal must stay on rollback failure");
        let jval2: serde_json::Value = serde_json::from_str(&fs::read_to_string(&journal).unwrap()).unwrap();
        let rb_dir2 = PathBuf::from(jval2["rollback_dir"].as_str().unwrap());
        assert_eq!(fs::read(rb_dir2.join("nvse_loader.exe")).unwrap(), b"loader-v1");
    }

    #[test]
    fn game_root_upgrade_dropping_old_file_does_not_reinstall_when_obsolete_file_missing() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let game = inst.game_path.clone().unwrap();

        let v1_zip = t.path().join("nvse-v1.zip");
        make_zip(&v1_zip, &[("nvse_loader.exe", b"v1"), ("obsolete.dll", b"old")]);
        let mut r1 = FakeRemote::default();
        r1.add(3, "xNVSE", vec![(31, "v1", "nvse-v1.zip", Some(v1_zip))]);
        let recipe = t.path().join("pack.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='xNVSE'\nnexus=3\ntarget='game-root'\n").unwrap();
        let (lock1, _) = plan(&recipe, &r1).unwrap();
        apply(&lock1, &inst, &r1, &Options::default(), &|_| {}).unwrap();

        // v2 no longer ships obsolete.dll: untouched obsolete file is removed on upgrade.
        let v2_zip = t.path().join("nvse-v2.zip");
        make_zip(&v2_zip, &[("nvse_loader.exe", b"v2")]);
        let mut r2 = FakeRemote::default();
        r2.add(3, "xNVSE", vec![(32, "v2", "nvse-v2.zip", Some(v2_zip))]);
        let (lock2, _) = plan(&recipe, &r2).unwrap();
        apply(&lock2, &inst, &r2, &Options::default(), &|_| {}).unwrap();
        assert!(!game.join("obsolete.dll").exists());

        // Subsequent apply must see xNVSE as up to date despite obsolete.dll being gone.
        let rep = apply(&lock2, &inst, &r2, &Options::default(), &|_| {}).unwrap();
        assert!(rep.installed.is_empty(), "should not reinstall for dropped v1 file: {:?}", rep.installed);
        assert_eq!(rep.up_to_date, vec!["xNVSE"]);
    }

    #[test]
    fn unchanged_fomod_dependent_is_reevaluated_when_dependency_is_disabled() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a_esp = plugin_bytes(true, &["FalloutNV.esm"]);
        let a_zip = t.path().join("a.zip");
        make_zip(&a_zip, &[("ModA.esm", &a_esp)]);

        let xml = r#"<config><installSteps><installStep name="S"><optionalFileGroups><group name="Patch" type="SelectAny">
            <plugins order="Explicit">
              <plugin name="For ModA"><description/><files><file source="patch.esp" destination="PatchForA.esp"/></files>
                <typeDescriptor><dependencyType><defaultType name="Optional"/><patterns><pattern>
                  <dependencies><fileDependency file="ModA.esm" state="Active"/></dependencies><type name="Recommended"/>
                </pattern></patterns></dependencyType></typeDescriptor>
              </plugin>
            </plugins></group></optionalFileGroups></installStep></installSteps></config>"#;
        let patch_esp = plugin_bytes(false, &["FalloutNV.esm", "ModA.esm"]);
        let b_zip = t.path().join("b.zip");
        make_zip(&b_zip, &[("fomod/ModuleConfig.xml", xml.as_bytes()), ("patch.esp", &patch_esp)]);

        let mut r = FakeRemote::default();
        r.add(1, "ModA", vec![(11, "ModA", "a.zip", Some(a_zip))]);
        r.add(2, "ModB", vec![(21, "ModB", "b.zip", Some(b_zip))]);

        // Run 1: both ModA and FOMOD ModB installed -> PatchForA.esp is installed.
        let recipe = t.path().join("pack.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='ModA'\nnexus=1\n[[mod]]\nname='ModB'\nnexus=2\n").unwrap();
        let (lock1, _) = plan(&recipe, &r).unwrap();
        apply(&lock1, &inst, &r, &Options::default(), &|_| {}).unwrap();
        assert!(inst.mods_dir.join("ModB/PatchForA.esp").is_file());

        // Run 2: disable ModA while leaving ModB unchanged -> ModB must re-evaluate and drop PatchForA.esp.
        fs::write(
            &recipe,
            "[pack]\nname='P'\n[[mod]]\nname='ModA'\nnexus=1\nenabled=false\n[[mod]]\nname='ModB'\nnexus=2\n",
        )
        .unwrap();
        let (lock2, _) = plan(&recipe, &r).unwrap();
        let rep2 = apply(&lock2, &inst, &r, &Options::default(), &|_| {}).unwrap();
        assert_eq!(rep2.installed, vec!["ModB"]);
        assert!(!inst.mods_dir.join("ModB/PatchForA.esp").exists());
        assert!(rep2.check.as_ref().unwrap().is_clean(), "{:?}", rep2.check);

        // Run 3: second apply with same lock is a no-op.
        let rep3 = apply(&lock2, &inst, &r, &Options::default(), &|_| {}).unwrap();
        assert!(rep3.installed.is_empty());
        assert_eq!(rep3.up_to_date, vec!["ModB"]);

        // Run 4: re-enabling ModA causes ModB to re-evaluate and restore PatchForA.esp.
        let rep4 = apply(&lock1, &inst, &r, &Options::default(), &|_| {}).unwrap();
        assert_eq!(rep4.installed, vec!["ModB"]);
        assert!(inst.mods_dir.join("ModB/PatchForA.esp").is_file());
    }

    #[test]
    fn replaced_removed_mod_folder_is_treated_as_foreign() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a_zip = t.path().join("a.zip");
        let b_zip = t.path().join("b.zip");
        make_zip(&a_zip, &[("a.txt", b"a-v1")]);
        make_zip(&b_zip, &[("b.txt", b"b-v1")]);

        let mut r = FakeRemote::default();
        r.add(1, "Mod A", vec![(11, "A", "a.zip", Some(a_zip))]);
        r.add(2, "Mod B", vec![(21, "B", "b.zip", Some(b_zip))]);

        let pack_a = t.path().join("pack-a.toml");
        fs::write(&pack_a, "[pack]\nname='Pack A'\n[[mod]]\nname='Mod A'\nnexus=1\n").unwrap();
        let pack_b = t.path().join("pack-b.toml");
        fs::write(&pack_b, "[pack]\nname='Pack B'\n[[mod]]\nname='Mod B'\nnexus=2\n").unwrap();

        let (lock_a, _) = plan(&pack_a, &r).unwrap();
        let (lock_b, _) = plan(&pack_b, &r).unwrap();

        apply(&lock_a, &inst, &r, &Options::default(), &|_| {}).unwrap();
        apply(&lock_b, &inst, &r, &Options::default(), &|_| {}).unwrap();

        // User deletes Pip's old folder and replaces it with their own unrelated folder of the same name.
        let mod_a = inst.mods_dir.join("Mod A");
        fs::remove_dir_all(&mod_a).unwrap();
        fs::create_dir_all(&mod_a).unwrap();
        fs::write(mod_a.join("user_custom.txt"), b"do-not-overwrite").unwrap();

        let err = apply(&lock_a, &inst, &r, &Options::default(), &|_| {}).unwrap_err().to_string();
        assert!(err.contains("not installed by Pip"), "{err}");
        assert_eq!(fs::read(mod_a.join("user_custom.txt")).unwrap(), b"do-not-overwrite");
    }

    #[test]
    fn failed_game_root_rename_preserves_readonly_destination() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("source");
        let target = t.path().join("target");
        fs::write(&src, b"new").unwrap();
        fs::write(&target, b"old").unwrap();
        let mut perms = fs::metadata(&target).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&target, perms).unwrap();
        FAIL_AT.with(|f| f.set("rename-after-readonly"));
        let result = atomic_game_root_copy(&src, &target);
        FAIL_AT.with(|f| f.set(""));
        assert!(result.is_err());
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert!(fs::metadata(&target).unwrap().permissions().readonly());
        crate::paths::clear_readonly(&target);
    }

    #[test]
    fn cross_process_apply_blocks_apply_and_recovery() {
        use std::time::{Duration, Instant};
        if let Some(root) = std::env::var_os("PIP_LOCK_TEST_CHILD") {
            let root = PathBuf::from(root);
            let inst = instance(&root);
            let zip = root.join("child.zip");
            make_zip(&zip, &[("file.txt", b"data")]);
            let mut remote = FakeRemote::default();
            remote.add(3, "Example", vec![(31, "v1", "child.zip", Some(zip))]);
            let recipe = root.join("child.toml");
            fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='Example'\nnexus=3\n").unwrap();
            let (lock, _) = plan(&recipe, &remote).unwrap();
            apply(&lock, &inst, &remote, &Options::default(), &|_| {
                fs::write(root.join("ready"), b"ready").unwrap();
                let deadline = Instant::now() + Duration::from_secs(20);
                while !root.join("release").exists() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert!(root.join("release").exists(), "parent timed out");
            })
            .unwrap();
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "apply::tests::cross_process_apply_blocks_apply_and_recovery", "--nocapture"])
            .env("PIP_LOCK_TEST_CHILD", t.path())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !t.path().join("ready").exists() && Instant::now() < deadline {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("child exited early: {status}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(t.path().join("ready").exists(), "child did not reach install");
        let remote = FakeRemote::default();
        let recipe = t.path().join("empty.toml");
        fs::write(&recipe, "[pack]\nname='P'\n").unwrap();
        let (lock, _) = plan(&recipe, &remote).unwrap();
        let apply_error = apply(&lock, &inst, &remote, &Options::default(), &|_| {}).unwrap_err().to_string();
        let recover_error = recover_game_root_journal(&inst).unwrap_err().to_string();
        fs::write(t.path().join("release"), b"release").unwrap();
        assert!(child.wait().unwrap().success());
        assert!(apply_error.contains("operation"), "{apply_error}");
        assert!(recover_error.contains("operation"), "{recover_error}");
    }

    #[test]
    fn game_root_directory_collision_does_not_leave_journal() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let collision = inst.game_path.as_ref().unwrap().join("nvse_loader.exe");
        fs::create_dir(&collision).unwrap();
        fs::write(collision.join("keep"), b"safe").unwrap();
        let zip = t.path().join("nvse.zip");
        make_zip(&zip, &[("nvse_loader.exe", b"loader")]);
        let mut remote = FakeRemote::default();
        remote.add(3, "xNVSE", vec![(31, "v1", "nvse.zip", Some(zip))]);
        let recipe = t.path().join("pack.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='xNVSE'\nnexus=3\ntarget='game-root'\n").unwrap();
        let (lock, _) = plan(&recipe, &remote).unwrap();
        assert!(apply(&lock, &inst, &remote, &Options::default(), &|_| {}).is_err());
        assert!(!inst.pip_dir().join("pending-mod-install.json").exists());
        assert_eq!(fs::read(collision.join("keep")).unwrap(), b"safe");
    }

    #[test]
    fn game_root_journal_records_created_files_before_mutation() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let game = inst.game_path.clone().unwrap();

        let v1_zip = t.path().join("nvse-v1.zip");
        make_zip(&v1_zip, &[("nvse_loader.exe", b"loader-v1")]);
        let mut r1 = FakeRemote::default();
        r1.add(3, "xNVSE", vec![(31, "v1", "nvse-v1.zip", Some(v1_zip))]);
        let recipe = t.path().join("pack.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='xNVSE'\nnexus=3\ntarget='game-root'\n").unwrap();
        let (lock1, _) = plan(&recipe, &r1).unwrap();
        apply(&lock1, &inst, &r1, &Options::default(), &|_| {}).unwrap();

        // v2 overwrites nvse_loader.exe AND creates brand-new new_extra.dll.
        let v2_zip = t.path().join("nvse-v2.zip");
        make_zip(&v2_zip, &[("nvse_loader.exe", b"loader-v2"), ("new_extra.dll", b"brand-new")]);
        let mut r2 = FakeRemote::default();
        r2.add(3, "xNVSE", vec![(32, "v2", "nvse-v2.zip", Some(v2_zip))]);
        let (lock2, _) = plan(&recipe, &r2).unwrap();
        FAIL_AT.with(|f| f.set("simulated-crash"));
        let res = apply(&lock2, &inst, &r2, &Options::default(), &|_| {});
        FAIL_AT.with(|f| f.set(""));
        assert!(res.is_err());

        let journal = inst.pip_dir().join("pending-mod-install.json");
        let jval: serde_json::Value = serde_json::from_str(&fs::read_to_string(&journal).unwrap()).unwrap();
        let created = jval["created"].as_array().expect("journal must record newly created file paths");
        assert!(
            created.iter().any(|c| c["rel"].as_str() == Some("new_extra.dll")),
            "journal missing created file new_extra.dll: {jval}"
        );
        let overwritten = jval["overwritten"].as_array().expect("journal must record overwritten file paths");
        assert!(
            overwritten.iter().any(|c| c["rel"].as_str() == Some("nvse_loader.exe")),
            "journal missing overwritten file nvse_loader.exe: {jval}"
        );
        assert!(game.join("new_extra.dll").is_file());

        // Recovery must restore overwritten files, remove newly created files, and clear the journal.
        recover_game_root_journal(&inst).unwrap();
        assert_eq!(fs::read(game.join("nvse_loader.exe")).unwrap(), b"loader-v1");
        assert!(!game.join("new_extra.dll").exists(), "recovery must remove untracked newly created file");
        assert!(!journal.exists());
        assert!(State::load(&inst).is_ok());
    }

    #[test]
    fn game_root_upgrade_removes_untouched_obsolete_file_and_protects_modified_or_shared_files() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let game = inst.game_path.clone().unwrap();

        let v1_zip = t.path().join("nvse-v1.zip");
        make_zip(
            &v1_zip,
            &[
                ("nvse_loader.exe", b"loader-v1"),
                ("obsolete_untouched.dll", b"old-untouched"),
                ("obsolete_modified.dll", b"old-orig"),
                ("shared.dll", b"shared-bytes"),
            ],
        );
        let other_zip = t.path().join("other.zip");
        make_zip(&other_zip, &[("shared.dll", b"shared-bytes"), ("other.dll", b"other")]);

        let mut r1 = FakeRemote::default();
        r1.add(3, "xNVSE", vec![(31, "v1", "nvse-v1.zip", Some(v1_zip))]);
        r1.add(4, "OtherRoot", vec![(41, "other", "other.zip", Some(other_zip.clone()))]);
        let recipe = t.path().join("pack.toml");
        fs::write(
            &recipe,
            "[pack]\nname='P'\n\
             [[mod]]\nname='xNVSE'\nnexus=3\ntarget='game-root'\n\
             [[mod]]\nname='OtherRoot'\nnexus=4\ntarget='game-root'\n",
        )
        .unwrap();
        let (lock1, _) = plan(&recipe, &r1).unwrap();
        apply(&lock1, &inst, &r1, &Options::default(), &|_| {}).unwrap();

        // User edits obsolete_modified.dll before upgrading xNVSE.
        fs::write(game.join("obsolete_modified.dll"), b"user-edited").unwrap();

        // First test rollback when state.save fails: untouched obsolete file must be restored!
        let v2_zip = t.path().join("nvse-v2.zip");
        make_zip(&v2_zip, &[("nvse_loader.exe", b"loader-v2")]);
        let mut r2 = FakeRemote::default();
        r2.add(3, "xNVSE", vec![(32, "v2", "nvse-v2.zip", Some(v2_zip))]);
        r2.add(4, "OtherRoot", vec![(41, "other", "other.zip", Some(other_zip))]);
        let (lock2, _) = plan(&recipe, &r2).unwrap();

        FAIL_AT.with(|f| f.set("state-save"));
        let err = apply(&lock2, &inst, &r2, &Options::default(), &|_| {});
        FAIL_AT.with(|f| f.set(""));
        assert!(err.is_err());
        assert_eq!(fs::read(game.join("nvse_loader.exe")).unwrap(), b"loader-v1");
        assert_eq!(fs::read(game.join("obsolete_untouched.dll")).unwrap(), b"old-untouched");
        assert_eq!(fs::read(game.join("obsolete_modified.dll")).unwrap(), b"user-edited");

        // Now complete the upgrade cleanly.
        let rep = apply(&lock2, &inst, &r2, &Options::default(), &|_| {}).unwrap();
        assert!(!game.join("obsolete_untouched.dll").exists(), "untouched obsolete DLL must be removed on upgrade");
        assert_eq!(
            fs::read(game.join("obsolete_modified.dll")).unwrap(),
            b"user-edited",
            "user-modified obsolete file must never be deleted"
        );
        assert_eq!(
            fs::read(game.join("shared.dll")).unwrap(),
            b"shared-bytes",
            "file still owned by another game-root mod must not be deleted"
        );
        assert!(
            rep.notes.iter().any(|n| n.contains("obsolete_modified.dll")),
            "expected note about skipped modified obsolete file: {:?}",
            rep.notes
        );
    }

    #[test]
    fn user_replacement_before_pack_removal_is_never_marked_pip_owned() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a_zip = t.path().join("a.zip");
        let b_zip = t.path().join("b.zip");
        make_zip(&a_zip, &[("a.txt", b"a-v1")]);
        make_zip(&b_zip, &[("b.txt", b"b-v1")]);

        let mut r = FakeRemote::default();
        r.add(1, "Mod A", vec![(11, "A", "a.zip", Some(a_zip))]);
        r.add(2, "Mod B", vec![(21, "B", "b.zip", Some(b_zip))]);

        let pack_a = t.path().join("pack-a.toml");
        fs::write(&pack_a, "[pack]\nname='Pack A'\n[[mod]]\nname='Mod A'\nnexus=1\n").unwrap();
        let pack_b = t.path().join("pack-b.toml");
        fs::write(&pack_b, "[pack]\nname='Pack B'\n[[mod]]\nname='Mod B'\nnexus=2\n").unwrap();

        let (lock_a, _) = plan(&pack_a, &r).unwrap();
        let (lock_b, _) = plan(&pack_b, &r).unwrap();

        apply(&lock_a, &inst, &r, &Options::default(), &|_| {}).unwrap();

        // User replaces mods/Mod A BEFORE switching to Pack B (before Mod A leaves the pack).
        let mod_a = inst.mods_dir.join("Mod A");
        fs::remove_dir_all(&mod_a).unwrap();
        fs::create_dir_all(&mod_a).unwrap();
        fs::write(mod_a.join("user_before_removal.txt"), b"keep-me").unwrap();

        // Switching to Pack B removes Mod A from the pack; it must NOT claim ownership of the user's replacement.
        apply(&lock_b, &inst, &r, &Options::default(), &|_| {}).unwrap();

        // Switching back to Pack A without --force must refuse to overwrite the user's folder.
        let err = apply(&lock_a, &inst, &r, &Options::default(), &|_| {}).unwrap_err().to_string();
        assert!(err.contains("not installed by Pip"), "{err}");
        assert_eq!(fs::read(mod_a.join("user_before_removal.txt")).unwrap(), b"keep-me");
    }

    #[test]
    fn legacy_state_without_fomod_deps_migrates_and_reevaluates_fomod_dependents() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a_esp = plugin_bytes(true, &["FalloutNV.esm"]);
        let a_zip = t.path().join("a.zip");
        make_zip(&a_zip, &[("ModA.esm", &a_esp)]);
        let plain_zip = t.path().join("plain.zip");
        make_zip(&plain_zip, &[("textures/x.dds", b"tex")]);

        let xml = r#"<config><installSteps><installStep name="S"><optionalFileGroups><group name="Patch" type="SelectAny">
            <plugins order="Explicit">
              <plugin name="For ModA"><description/><files><file source="patch.esp" destination="PatchForA.esp"/></files>
                <typeDescriptor><dependencyType><defaultType name="Optional"/><patterns><pattern>
                  <dependencies><fileDependency file="ModA.esm" state="Active"/></dependencies><type name="Recommended"/>
                </pattern></patterns></dependencyType></typeDescriptor>
              </plugin>
            </plugins></group></optionalFileGroups></installStep></installSteps></config>"#;
        let patch_esp = plugin_bytes(false, &["FalloutNV.esm", "ModA.esm"]);
        let b_zip = t.path().join("b.zip");
        make_zip(&b_zip, &[("fomod/ModuleConfig.xml", xml.as_bytes()), ("patch.esp", &patch_esp)]);

        let mut r = FakeRemote::default();
        r.add(1, "ModA", vec![(11, "ModA", "a.zip", Some(a_zip))]);
        r.add(2, "ModB", vec![(21, "ModB", "b.zip", Some(b_zip))]);
        r.add(3, "ModPlain", vec![(31, "ModPlain", "plain.zip", Some(plain_zip))]);

        let recipe = t.path().join("pack.toml");
        fs::write(
            &recipe,
            "[pack]\nname='P'\n\
             [[mod]]\nname='ModA'\nnexus=1\n\
             [[mod]]\nname='ModPlain'\nnexus=3\n\
             [[mod]]\nname='ModB'\nnexus=2\n",
        )
        .unwrap();
        let (lock1, _) = plan(&recipe, &r).unwrap();
        apply(&lock1, &inst, &r, &Options::default(), &|_| {}).unwrap();
        assert!(inst.mods_dir.join("ModB/PatchForA.esp").is_file());

        // Rewrite state.json to simulate a legacy Pip state before fomod_deps tracking existed.
        let state_path = State::path(&inst);
        let mut raw: serde_json::Value = serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
        for (_, rec) in raw["mods"].as_object_mut().unwrap() {
            rec.as_object_mut().unwrap().remove("fomod_deps");
            rec.as_object_mut().unwrap().remove("fomod_deps_tracked");
        }
        fs::write(&state_path, serde_json::to_string_pretty(&raw).unwrap()).unwrap();

        // Disable ModA: ModB must be detected and re-evaluated; ModPlain must NOT be reinstalled.
        fs::write(
            &recipe,
            "[pack]\nname='P'\n\
             [[mod]]\nname='ModA'\nnexus=1\nenabled=false\n\
             [[mod]]\nname='ModPlain'\nnexus=3\n\
             [[mod]]\nname='ModB'\nnexus=2\n",
        )
        .unwrap();
        let (lock2, _) = plan(&recipe, &r).unwrap();
        lock2.save(&crate::lock::lock_path(&recipe)).unwrap();

        let pv = crate::view::pack(&recipe, Some(&inst), None).unwrap();
        let mod_b_view = pv.mods.iter().find(|m| m.name == "ModB").unwrap();
        assert_eq!(mod_b_view.status, crate::view::Status::Update, "view::pack must show ModB as Update");

        let rep = apply(&lock2, &inst, &r, &Options::default(), &|_| {}).unwrap();
        assert_eq!(rep.installed, vec!["ModB"]);
        assert_eq!(rep.up_to_date, vec!["ModPlain"]);
        assert!(!inst.mods_dir.join("ModB/PatchForA.esp").exists());
        assert!(rep.check.as_ref().unwrap().is_clean(), "{:?}", rep.check);

        // Plain mod migrated silently to fomod_deps_tracked = true.
        let migrated = State::load(&inst).unwrap();
        assert!(migrated.mods["modplain"].fomod_deps_tracked);
        assert!(migrated.mods["modb"].fomod_deps_tracked);
    }

    #[test]
    fn needs_nexus_fetch_detects_uncached_fomod_dependency_reinstall() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let a_esp = plugin_bytes(true, &["FalloutNV.esm"]);
        let a_zip = t.path().join("a.zip");
        make_zip(&a_zip, &[("ModA.esm", &a_esp)]);

        let xml = r#"<config><installSteps><installStep name="S"><optionalFileGroups><group name="Patch" type="SelectAny">
            <plugins order="Explicit">
              <plugin name="For ModA"><description/><files><file source="patch.esp" destination="PatchForA.esp"/></files>
                <typeDescriptor><dependencyType><defaultType name="Optional"/><patterns><pattern>
                  <dependencies><fileDependency file="ModA.esm" state="Active"/></dependencies><type name="Recommended"/>
                </pattern></patterns></dependencyType></typeDescriptor>
              </plugin>
            </plugins></group></optionalFileGroups></installStep></installSteps></config>"#;
        let patch_esp = plugin_bytes(false, &["FalloutNV.esm", "ModA.esm"]);
        let b_zip = t.path().join("b.zip");
        make_zip(&b_zip, &[("fomod/ModuleConfig.xml", xml.as_bytes()), ("patch.esp", &patch_esp)]);

        let mut r = FakeRemote::default();
        r.add(1, "ModA", vec![(11, "ModA", "a.zip", Some(a_zip))]);
        r.add(2, "ModB", vec![(21, "ModB", "b.zip", Some(b_zip))]);

        let recipe = t.path().join("pack.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='ModA'\nnexus=1\n[[mod]]\nname='ModB'\nnexus=2\n").unwrap();
        let (lock1, _) = plan(&recipe, &r).unwrap();
        apply(&lock1, &inst, &r, &Options::default(), &|_| {}).unwrap();

        // Wipe Pip's cache so a FOMOD re-evaluation of ModB requires downloading from Nexus.
        crate::paths::remove_dir_all_force(&inst.pip_dir().join("cache")).unwrap();

        // Disable ModA while leaving ModB unchanged.
        fs::write(
            &recipe,
            "[pack]\nname='P'\n[[mod]]\nname='ModA'\nnexus=1\nenabled=false\n[[mod]]\nname='ModB'\nnexus=2\n",
        )
        .unwrap();
        let (lock2, _) = plan(&recipe, &r).unwrap();
        let state = State::load(&inst).unwrap();
        assert!(mod_up_to_date(&lock2.mods[1], &state, &inst), "fingerprint itself is unchanged");
        assert!(
            needs_nexus_fetch(&lock2, &state, &inst, None, false),
            "needs_nexus_fetch must return true when uncached FOMOD mod needs dependency re-evaluation"
        );

        // Also when state.json is legacy (no fomod_deps_tracked) and cache is wiped.
        let mut legacy_state = State::load(&inst).unwrap();
        legacy_state.mods.get_mut("modb").unwrap().fomod_deps.clear();
        legacy_state.mods.get_mut("modb").unwrap().fomod_deps_tracked = false;
        assert!(
            needs_nexus_fetch(&lock2, &legacy_state, &inst, None, false),
            "legacy uncached FOMOD with now-missing master must also report needs_nexus_fetch = true"
        );
    }

    #[test]
    fn checked_recovery_rejects_a_changed_journal_without_mutation() {
        use sha2::{Digest, Sha256};
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let zip = t.path().join("v.zip");
        make_zip(&zip, &[("loader.exe", b"new")]);
        let mut remote = FakeRemote::default();
        remote.add(3, "xNVSE", vec![(31, "v", "v.zip", Some(zip))]);
        let recipe = t.path().join("pack.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='xNVSE'\nnexus=3\ntarget='game-root'\n").unwrap();
        let (lock, _) = plan(&recipe, &remote).unwrap();
        FAIL_AT.with(|f| f.set("simulated-crash"));
        assert!(apply(&lock, &inst, &remote, &Options::default(), &|_| {}).is_err());
        FAIL_AT.with(|f| f.set(""));
        let path = inst.pip_dir().join("pending-mod-install.json");
        let mut hash = Sha256::new();
        hash.update(serde_json::to_vec(&inst).unwrap());
        hash.update(fs::read(&path).unwrap());
        let identity: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        let mut bytes = fs::read(&path).unwrap();
        bytes.push(b' ');
        fs::write(&path, bytes).unwrap();
        assert!(recover_game_root_journal_checked(&inst, &identity).is_err());
        assert!(path.exists());
        assert_eq!(fs::read(inst.game_path.as_ref().unwrap().join("loader.exe")).unwrap(), b"new");
    }

    #[test]
    fn interrupted_game_root_copy_never_leaves_partial_destination() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("source");
        fs::write(&src, b"complete payload").unwrap();
        let target = t.path().join("target");
        let journal: GameRootJournal = serde_json::from_value(serde_json::json!({
            "kind": "game-root", "mod": "mod", "target": t.path(),
            "rollback_dir": t.path().join("rollback"), "new_fingerprint": "new", "instructions": "test"
        }))
        .unwrap();
        let plan = GameRootPlan { sources: vec![("target".into(), src, target.clone())], journal, notes: vec![] };
        for point in ["copy-interrupted", "copy-before-rename"] {
            for existing in [false, true] {
                if existing {
                    fs::write(&target, b"old user content").unwrap();
                } else if target.exists() {
                    fs::remove_file(&target).unwrap();
                }
                FAIL_AT.with(|f| f.set(point));
                assert!(execute_game_root(&plan).is_err());
                FAIL_AT.with(|f| f.set(""));
                if existing {
                    assert_eq!(fs::read(&target).unwrap(), b"old user content");
                } else {
                    assert!(!target.exists());
                }
            }
        }
    }

    #[test]
    fn modified_managed_folder_upgrade_requires_explicit_replacement() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let recipe = t.path().join("pack.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='Mod'\nnexus=3\n").unwrap();
        let v1 = t.path().join("v1.zip");
        make_zip(&v1, &[("a.txt", b"old")]);
        let mut r1 = FakeRemote::default();
        r1.add(3, "Mod", vec![(31, "v1", "v1.zip", Some(v1))]);
        let (lock1, _) = plan(&recipe, &r1).unwrap();
        apply(&lock1, &inst, &r1, &Options::default(), &|_| {}).unwrap();
        fs::write(inst.mods_dir.join("Mod/user.txt"), b"user").unwrap();
        let v2 = t.path().join("v2.zip");
        make_zip(&v2, &[("a.txt", b"new")]);
        let mut r2 = FakeRemote::default();
        r2.add(3, "Mod", vec![(32, "v2", "v2.zip", Some(v2))]);
        let (lock2, _) = plan(&recipe, &r2).unwrap();
        let err = apply(&lock2, &inst, &r2, &Options::default(), &|_| {}).unwrap_err().to_string();
        assert!(err.contains("modified"), "{err}");
        assert_eq!(fs::read(inst.mods_dir.join("Mod/user.txt")).unwrap(), b"user");
        assert_eq!(fs::read(inst.mods_dir.join("Mod/a.txt")).unwrap(), b"old");
        let opts = Options { replace_foreign: true, ..Options::default() };
        let report = apply(&lock2, &inst, &r2, &opts, &|_| {}).unwrap();
        assert_eq!(fs::read(inst.mods_dir.join("Mod/a.txt")).unwrap(), b"new");
        let backup_root = inst.mods_dir.parent().unwrap().join(".pip-mod-backups");
        assert!(fs::read_dir(backup_root).unwrap().any(|entry| {
            entry.ok().is_some_and(|e| fs::read(e.path().join("user.txt")).ok().as_deref() == Some(b"user"))
        }));
        assert!(report.notes.iter().any(|n| n.contains("previous folder moved")));
    }

    #[test]
    fn legacy_uncached_installer_is_not_assumed_up_to_date() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let zip = t.path().join("v.zip");
        make_zip(&zip, &[("texture.dds", b"data")]);
        let mut remote = FakeRemote::default();
        remote.add(3, "Mod", vec![(31, "v", "v.zip", Some(zip))]);
        let recipe = t.path().join("pack.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='Mod'\nnexus=3\n").unwrap();
        let (lock, _) = plan(&recipe, &remote).unwrap();
        apply(&lock, &inst, &remote, &Options::default(), &|_| {}).unwrap();
        let mut state = State::load(&inst).unwrap();
        state.mods.get_mut("mod").unwrap().fomod_deps_tracked = false;
        crate::paths::remove_dir_all_force(&inst.pip_dir().join("cache")).unwrap();
        assert!(stale_fomod_mods(&lock, &state, &inst, None, false).contains("mod"));
    }

    #[test]
    fn game_root_recovery_after_saved_state_keeps_files_and_record_consistent() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let game = inst.game_path.clone().unwrap();
        let recipe = t.path().join("pack.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='xNVSE'\nnexus=3\ntarget='game-root'\n").unwrap();
        let v1 = t.path().join("v1.zip");
        make_zip(&v1, &[("loader.exe", b"old")]);
        let mut r1 = FakeRemote::default();
        r1.add(3, "xNVSE", vec![(31, "v1", "v1.zip", Some(v1))]);
        let (lock1, _) = plan(&recipe, &r1).unwrap();
        apply(&lock1, &inst, &r1, &Options::default(), &|_| {}).unwrap();
        let v2 = t.path().join("v2.zip");
        make_zip(&v2, &[("loader.exe", b"new")]);
        let mut r2 = FakeRemote::default();
        r2.add(3, "xNVSE", vec![(32, "v2", "v2.zip", Some(v2))]);
        let (lock2, _) = plan(&recipe, &r2).unwrap();
        FAIL_AT.with(|f| f.set("game-root-after-save"));
        let result = apply(&lock2, &inst, &r2, &Options::default(), &|_| {});
        FAIL_AT.with(|f| f.set(""));
        assert!(result.is_err());
        FAIL_AT.with(|f| f.set("recovery-clear-journal"));
        assert!(recover_game_root_journal(&inst).is_err());
        FAIL_AT.with(|f| f.set(""));
        let pending = inspect_pending_install(&inst).unwrap().unwrap();
        assert!(pending.recoverable, "{:?}", pending.conflicts);
        assert!(pending.rollback_dir.unwrap().join("loader.exe").exists());
        recover_game_root_journal(&inst).unwrap();
        let state = State::load(&inst).unwrap();
        assert_eq!(fs::read(game.join("loader.exe")).unwrap(), b"old");
        assert_eq!(state.mods["xnvse"].fingerprint, lock1.mods[0].fingerprint());
    }

    #[test]
    fn game_root_recovery_protects_user_edited_files_and_verifies_restoration() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let game = inst.game_path.clone().unwrap();

        let v1_zip = t.path().join("nvse-v1.zip");
        make_zip(&v1_zip, &[("nvse_loader.exe", b"loader-v1"), ("old.dll", b"old-v1")]);
        let mut r1 = FakeRemote::default();
        r1.add(3, "xNVSE", vec![(31, "v1", "nvse-v1.zip", Some(v1_zip))]);
        let recipe = t.path().join("pack.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='xNVSE'\nnexus=3\ntarget='game-root'\n").unwrap();
        let (lock1, _) = plan(&recipe, &r1).unwrap();
        apply(&lock1, &inst, &r1, &Options::default(), &|_| {}).unwrap();

        // v2 overwrites nvse_loader.exe, creates new_extra.dll, and removes untouched old.dll.
        let v2_zip = t.path().join("nvse-v2.zip");
        make_zip(&v2_zip, &[("nvse_loader.exe", b"loader-v2"), ("new_extra.dll", b"new-v2")]);
        let mut r2 = FakeRemote::default();
        r2.add(3, "xNVSE", vec![(32, "v2", "nvse-v2.zip", Some(v2_zip))]);
        let (lock2, _) = plan(&recipe, &r2).unwrap();
        FAIL_AT.with(|f| f.set("simulated-crash"));
        let res = apply(&lock2, &inst, &r2, &Options::default(), &|_| {});
        FAIL_AT.with(|f| f.set(""));
        assert!(res.is_err());
        assert!(!game.join("old.dll").exists());

        // Case A: user edited the newly created file after the crash -> inspect & recovery MUST fail closed.
        fs::write(game.join("new_extra.dll"), b"user-edited-new").unwrap();
        let inspected_a = inspect_pending_install(&inst).unwrap().unwrap();
        assert!(!inspected_a.recoverable);
        assert!(inspected_a.conflicts.iter().any(|c| c.contains("new_extra.dll")));
        let err_a = recover_game_root_journal(&inst).unwrap_err().to_string();
        assert!(err_a.contains("new_extra.dll") && err_a.contains("conflict"), "{err_a}");
        assert_eq!(fs::read(game.join("new_extra.dll")).unwrap(), b"user-edited-new");
        assert!(inst.pip_dir().join("pending-mod-install.json").exists());

        // Case B: user edited the overwritten file after the crash -> recovery MUST fail closed and keep it.
        fs::write(game.join("new_extra.dll"), b"new-v2").unwrap();
        fs::write(game.join("nvse_loader.exe"), b"user-patched-exe").unwrap();
        let err_b = recover_game_root_journal(&inst).unwrap_err().to_string();
        assert!(err_b.contains("nvse_loader.exe") && err_b.contains("conflict"), "{err_b}");
        assert_eq!(fs::read(game.join("nvse_loader.exe")).unwrap(), b"user-patched-exe");

        // Case C: user placed a custom file where old.dll was removed -> recovery MUST fail closed.
        fs::write(game.join("nvse_loader.exe"), b"loader-v2").unwrap();
        fs::write(game.join("old.dll"), b"user-custom-old").unwrap();
        let err_c = recover_game_root_journal(&inst).unwrap_err().to_string();
        assert!(err_c.contains("old.dll") && err_c.contains("conflict"), "{err_c}");
        assert_eq!(fs::read(game.join("old.dll")).unwrap(), b"user-custom-old");

        // Case D: once conflicts are resolved, inspect shows recoverable and recovery verifies exact restoration.
        fs::remove_file(game.join("old.dll")).unwrap();
        let inspected_ok = inspect_pending_install(&inst).unwrap().unwrap();
        assert!(inspected_ok.recoverable && inspected_ok.conflicts.is_empty());
        let rep = recover_game_root_journal(&inst).unwrap();
        assert_eq!(rep.mod_name, "xNVSE");
        assert!(rep.restored.contains(&"nvse_loader.exe".to_string()));
        assert!(rep.restored.contains(&"old.dll".to_string()));
        assert_eq!(rep.removed, vec!["new_extra.dll"]);
        assert_eq!(fs::read(game.join("nvse_loader.exe")).unwrap(), b"loader-v1");
        assert_eq!(fs::read(game.join("old.dll")).unwrap(), b"old-v1");
        assert!(!game.join("new_extra.dll").exists());
        assert!(!inst.pip_dir().join("pending-mod-install.json").exists());
        assert!(inspect_pending_install(&inst).unwrap().is_none());
    }
}
