//! Installing a lock into an MO2 instance.
//!
//! Order of work: download (into MO2's downloads folder, with `.meta`
//! files), extract into `<instance>/pip/staging`, build each mod folder
//! there, swap it into `mods/`, then rewrite the profile's modlist and
//! plugin files after backing them up to `<instance>/pip/backups/<time>`.
//!
//! `<instance>/pip/state.json` records what Pip installed, so a second run
//! skips unchanged mods and Pip never overwrites a folder it did not make
//! unless forced (and then the old folder goes to the backup).

use crate::fomod::{self, Choice, FileState};
use crate::layout::{self, Layout};
use crate::lock::{Lock, LockedMod, Remote};
use crate::mo2::{self, Instance, ModState, Profile};
use crate::plugins::{self, CheckReport, PluginInfo};
use crate::recipe::Target;
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default)]
pub struct Options {
    pub profile: Option<String>,
    pub dry_run: bool,
    /// Proceed while MO2 runs, and replace mod folders Pip did not create.
    pub force: bool,
    /// Add these mods without disabling Pip mods missing from the lock.
    pub partial: bool,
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
        match fs::read_to_string(State::path(inst)) {
            Ok(t) => serde_json::from_str(&t).context("parsing pip/state.json"),
            Err(_) => Ok(State::default()),
        }
    }
    pub fn save(&self, inst: &Instance) -> Result<()> {
        fs::create_dir_all(inst.pip_dir())?;
        fs::write(State::path(inst), serde_json::to_string_pretty(self)? + "\n")?;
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
            if e.state == ModState::Enabled && !replaced.contains(&e.name.to_lowercase()) {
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
        let lower = file.to_lowercase();
        let is_plugin = lower.ends_with(".esp") || lower.ends_with(".esm");
        // Pip ticks every plugin of the mods it installs.
        if !is_plugin || from_pack || self.ticked.contains(&lower) { FileState::Active } else { FileState::Inactive }
    }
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
        crate::paths::check_relative(&f.file_name)?;
        let dest = inst.downloads_dir.join(&f.file_name);
        let have = fs::metadata(&dest).ok().map(|m| m.len());
        let fresh = match (have, f.size) {
            (Some(h), Some(s)) => h == s,
            (Some(_), None) => true,
            _ => false,
        };
        if !fresh {
            log(&format!(
                "downloading {} ({})",
                f.file_name,
                f.size.map(human).unwrap_or_else(|| "size unknown".into())
            ));
            match (m.nexus_mod, f.file_id, &f.url) {
                (Some(mid), Some(fid), _) => {
                    remote.fetch_nexus(mid, fid, &dest, f.size)?;
                    mo2::write_download_meta(
                        &dest,
                        mid,
                        fid,
                        &f.display_name,
                        m.nexus_name.as_deref().unwrap_or(&m.name),
                        f.version.as_deref(),
                    )?;
                }
                (_, _, Some(url)) => {
                    remote.fetch_url(url, &dest, f.size)?;
                }
                _ => bail!("no way to download {}", f.file_name),
            }
            report.downloaded.push(f.file_name.clone());
        }
        out.push(dest);
    }
    Ok(out)
}

fn replace_dir(staged: &Path, target: &Path) -> Result<()> {
    if target.exists() {
        fs::remove_dir_all(target).with_context(|| format!("removing old {}", target.display()))?;
    }
    if fs::rename(staged, target).is_err() {
        crate::paths::copy_merge(staged, target)?;
        fs::remove_dir_all(staged)?;
    }
    Ok(())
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
    for (i, a) in archives.iter().enumerate() {
        let ex = staging.join(format!("x{i}"));
        crate::archive::extract(a, &ex)?;
        let (lay, notes) = layout::detect(&ex, m.subdir.as_deref())?;
        report.notes.extend(notes.into_iter().map(|n| format!("{}: {n}", m.name)));
        match lay {
            Layout::Fomod { root, config } => {
                let module = fomod::load(&config)?;
                let res = fomod::resolve(&module, &m.fomod, &file_state)?;
                report.notes.extend(res.notes.iter().map(|n| format!("{}: {n}", m.name)));
                fomod::install(&res.files, &root, &out)?;
                report.fomod.push(FomodReport { name: m.name.clone(), choices: res.choices });
            }
            Layout::Data { root } => {
                if !m.fomod.is_empty() {
                    bail!("recipe gives FOMOD choices but {} has no FOMOD installer", a.display());
                }
                crate::paths::copy_merge(&root, &out)?;
            }
        }
        fs::remove_dir_all(&ex).ok();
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
    let prev: HashSet<String> = previous.iter().map(|s| s.to_lowercase()).collect();
    let mut written = Vec::new();
    for (i, a) in archives.iter().enumerate() {
        let ex = staging.join(format!("x{i}"));
        crate::archive::extract(a, &ex)?;
        let root = layout::detect_game_root(&ex, m.subdir.as_deref())?;
        for e in walkdir::WalkDir::new(&root).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file()) {
            let rel = e.path().strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            let target = crate::paths::join_ci_create(game, &rel)?;
            if target.is_file() && !prev.contains(&rel.to_lowercase()) {
                let b = backup.join("game-root").join(&rel);
                fs::create_dir_all(b.parent().unwrap())?;
                fs::copy(&target, &b)?;
            }
            if let Some(p) = target.parent() {
                fs::create_dir_all(p)?;
            }
            fs::copy(e.path(), &target).with_context(|| format!("copying {rel} into the game folder"))?;
            written.push(rel);
        }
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
        if e.state == ModState::Enabled {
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
    for (path, want) in &changes {
        plugins::set_modified(path, *want).with_context(|| {
            format!("setting the date of {}; close the game and Mod Organizer, then try again", path.display())
        })?;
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
    if !opts.force
        && !opts.dry_run
        && !cfg!(test)
        && let Some(why) = mo2::busy()
    {
        bail!(why);
    }
    Ok(())
}

/// Repair the load order without installing or switching any mod: masters go
/// first, the official DLC is ticked, and the plugin files are dated to match.
pub fn fix_order(inst: &Instance, opts: &Options) -> Result<Report> {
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

pub fn apply(lock: &Lock, inst: &Instance, remote: &dyn Remote, opts: &Options, log: &dyn Fn(&str)) -> Result<Report> {
    writable(inst, opts)?;
    let profile = inst.profile(opts.profile.as_deref())?;
    let mut report = Report { dry_run: opts.dry_run, profile: profile.name.clone(), ..Default::default() };
    if lock.mods.iter().any(|m| m.target == Target::GameRoot) && inst.game_path.is_none() {
        bail!("this pack installs into the game folder, but the instance has no gamePath");
    }
    let mut state = State::load(inst)?;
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
    replaced.extend(lock.mods.iter().filter(|m| m.target == Target::Data).map(|m| m.name.to_lowercase()));
    let mut view = DataView::new(inst, &profile, &replaced)?;

    for (index, m) in lock.mods.iter().enumerate() {
        let key = m.name.to_lowercase();
        view.earlier = lock.mods[..index]
            .iter()
            .filter(|m| m.target == Target::Data && m.enabled)
            .map(|m| inst.mods_dir.join(&m.name))
            .collect();
        if m.target == Target::Manual {
            report.manual.push(ManualStep {
                name: m.name.clone(),
                steps: m.steps.clone().unwrap_or_default(),
                link: m.nexus_mod.map(nexus_link),
            });
            continue;
        }
        // A game-folder mod has no MO2 switch, so disabled means not placed.
        // Files from an earlier enabled run stay (removal is not built yet).
        if m.target == Target::GameRoot && !m.enabled {
            report.notes.push(format!("{} is disabled in the recipe; nothing put in the game folder", m.name));
            continue;
        }
        let rec = state.mods.get(&key);
        let fp = m.fingerprint();
        let mod_dir = inst.mods_dir.join(&m.name);
        let up_to_date = rec.is_some_and(|r| r.fingerprint == fp) && (m.target == Target::GameRoot || mod_dir.is_dir());
        if up_to_date {
            report.up_to_date.push(m.name.clone());
            continue;
        }
        let foreign = m.target == Target::Data && mod_dir.exists() && rec.is_none();
        if foreign && !opts.force {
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
            fs::remove_dir_all(&staging)?;
        }
        fs::create_dir_all(&staging)?;
        match m.target {
            Target::Data => {
                let out = install_data_mod(m, &archives, &staging, &view, &mut report)
                    .with_context(|| format!("installing {}", m.name))?;
                if foreign {
                    let b = backup.join("mods").join(&m.name);
                    fs::create_dir_all(b.parent().unwrap())?;
                    fs::rename(&mod_dir, &b).with_context(|| format!("moving old mods\\{} to the backup", m.name))?;
                    report.notes.push(format!("{}: previous folder moved to {}", m.name, b.display()));
                }
                fs::create_dir_all(&inst.mods_dir)?;
                replace_dir(&out, &mod_dir)?;
                let ids: Vec<(u64, u64)> = m.files.iter().filter_map(|f| Some((m.nexus_mod?, f.file_id?))).collect();
                mo2::write_mod_meta(
                    &mod_dir,
                    m.nexus_mod,
                    m.version.as_deref(),
                    &ids,
                    m.files.first().map(|f| f.file_name.as_str()),
                    m.why.as_deref(),
                )?;
                state.mods.insert(
                    key,
                    ModRecord { name: m.name.clone(), fingerprint: fp, target: m.target, root_files: vec![] },
                );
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
        fs::remove_dir_all(&staging).ok();
        report.installed.push(m.name.clone());
        // Save after every mod so an interrupted run resumes cleanly.
        state.save(inst)?;
    }

    if opts.dry_run {
        report.notes.push("dry run: nothing was downloaded or written; plugin order is computed on a real run".into());
        return Ok(report);
    }

    profile.backup(&backup.join("profile"))?;
    report.backup = Some(backup.clone());
    let data_mods: Vec<&LockedMod> = lock.mods.iter().filter(|m| m.target == Target::Data).collect();
    let managed: Vec<(String, bool)> = data_mods.iter().map(|m| (m.name.clone(), m.enabled)).collect();
    for k in &previously {
        report.notes.push(format!("{}: no longer in the pack; disabled, folder kept", state.mods[k].name));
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
    fs::remove_dir_all(&staging_root).ok();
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
    if name.trim().is_empty() || name.chars().any(|c| "<>:\"/\\|?*".contains(c)) {
        bail!("\"{name}\" cannot be a mod folder name");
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
        assert!(inst.downloads_dir.join("base.zip.meta").is_file());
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
}
