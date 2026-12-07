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
    if FAIL_AT.with(|f| f.get() == point) {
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
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub pack: Option<String>,
    #[serde(default)]
    pub mods: BTreeMap<String, ModRecord>,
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
                "an interrupted mod installation needs manual recovery; inspect {} and the mod backups before retrying",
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

fn install_data_mod(
    m: &LockedMod,
    archives: &[PathBuf],
    staging: &Path,
    view: &DataView,
    report: &mut Report,
) -> Result<PathBuf> {
    let out = staging.join("__out");
    fs::create_dir_all(&out)?;
    let file_state = |f: &str| view.state(f);
    let mut had_fomod = false;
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
    Ok(out)
}

fn install_game_root(
    m: &LockedMod,
    archives: &[PathBuf],
    staging: &Path,
    game: &Path,
    backup: &Path,
    previous: &[String],
) -> Result<Vec<String>> {
    let mut backed_up: HashSet<String> = previous.iter().map(|s| s.to_lowercase()).collect();
    let mut placed: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    let mut written: Vec<String> = previous.to_vec();
    let mut seen_rel: HashSet<String> = previous.iter().map(|s| s.to_lowercase()).collect();

    let copy_result: Result<()> = (|| {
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
                let target = crate::paths::join_ci_create(game, &rel)?;
                let key = rel.to_lowercase();
                let mut restore_src = None;
                if target.is_file() && backed_up.insert(key.clone()) {
                    let b = backup.join("game-root").join(&rel);
                    fs::create_dir_all(b.parent().unwrap())?;
                    fs::copy(&target, &b)?;
                    restore_src = Some(b);
                } else if target.is_file() {
                    let prior_b = backup.join("game-root").join(&rel);
                    if prior_b.is_file() {
                        restore_src = Some(prior_b);
                    }
                }
                if let Some(p) = target.parent() {
                    fs::create_dir_all(p)?;
                }
                crate::paths::clear_readonly(&target);
                fs::copy(e.path(), &target).with_context(|| format!("copying {rel} into the game folder"))?;
                placed.push((target, restore_src));
                if seen_rel.insert(key) {
                    written.push(rel);
                }
            }
            crate::paths::remove_dir_all_force(&ex).ok();
        }
        Ok(())
    })();

    if let Err(err) = copy_result {
        for (target, backup_src) in placed.into_iter().rev() {
            match backup_src {
                Some(b) if b.is_file() => {
                    crate::paths::clear_readonly(&target);
                    let _ = fs::copy(b, &target);
                }
                _ => {
                    crate::paths::clear_readonly(&target);
                    let _ = fs::remove_file(&target);
                }
            }
        }
        return Err(err);
    }
    Ok(written)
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

pub fn apply(lock: &Lock, inst: &Instance, remote: &dyn Remote, opts: &Options, log: &dyn Fn(&str)) -> Result<Report> {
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
        let current = state.mods.get(&m.name.to_lowercase()).is_some_and(|r| r.fingerprint == m.fingerprint())
            && (m.target == Target::GameRoot || inst.mods_dir.join(&m.name).is_dir());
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
    // Mods an earlier run installed that have left the pack.
    let previously: HashSet<String> = if opts.partial {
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
    replaced.extend(lock.mods.iter().filter(|m| m.target == Target::Data && m.enabled).map(|m| m.name.to_lowercase()));
    let mut view = DataView::new(inst, &profile, &replaced)?;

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
        let up_to_date = rec.is_some_and(|r| r.fingerprint == fp) && (m.target == Target::GameRoot || mod_dir.is_dir());
        if up_to_date {
            if !opts.dry_run {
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
        let foreign = m.target == Target::Data && mod_dir.exists() && rec.is_none();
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
                let out = install_data_mod(m, &archives, &staging, &view, &mut report)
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
                fs::create_dir_all(&inst.mods_dir)?;
                fs::create_dir_all(inst.pip_dir())?;
                let physical_mods = fs::canonicalize(&inst.mods_dir)?;
                let backup_root = physical_mods.parent().map(|p| p.join(".pip-mod-backups"));
                let journal_data = serde_json::json!({"target": mod_dir, "backup_root": backup_root,
                    "previous_fingerprint": rec.map(|r| &r.fingerprint), "new_fingerprint": fp,
                    "instructions": "Inspect the target and backup root. Restore the previous folder to match state.json, or reconcile state manually; then remove this journal."});
                {
                    use std::io::Write;
                    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&journal)?;
                    let write_res = file
                        .write_all(serde_json::to_string_pretty(&journal_data)?.as_bytes())
                        .and_then(|_| file.sync_all());
                    drop(file);
                    if let Err(e) = write_res {
                        fs::remove_file(&journal).ok();
                        return Err(e.into());
                    }
                }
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
                    key,
                    ModRecord { name: m.name.clone(), fingerprint: fp, target: m.target, root_files: vec![] },
                );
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
                if foreign && let Some(b) = replaced {
                    report.notes.push(format!("{}: previous folder moved to {}", m.name, b.display()));
                }
            }
            Target::GameRoot => {
                let game = inst.game_path.clone().unwrap();
                let prev = rec.map(|r| r.root_files.clone()).unwrap_or_default();
                let files = install_game_root(m, &archives, &staging, &game, &backup, &prev)?;
                report.notes.push(format!("{}: {} file(s) copied into {}", m.name, files.len(), game.display()));
                state.mods.insert(
                    key,
                    ModRecord { name: m.name.clone(), fingerprint: fp, target: m.target, root_files: files },
                );
            }
            Target::Manual => unreachable!(),
        }
        crate::paths::remove_dir_all_force(&staging).ok();
        report.installed.push(m.name.clone());
        // Save after every mod so an interrupted run resumes cleanly.
        if m.target != Target::Data {
            state.save(inst)?;
        }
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
        report.notes.push(format!("{}: no longer in the pack; disabled, folder kept", state.mods[k].name));
        state.mods.remove(k);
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
}
