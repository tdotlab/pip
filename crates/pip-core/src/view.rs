//! Read-only views for front ends (the desktop app): a pack with each mod's
//! install status, the load order with where each plugin comes from, and the
//! setup facts (game, MO2, xNVSE). Nothing here writes to disk.

use crate::apply::{self, State};
use crate::lock::{self, Lock, LockedMod};
use crate::mo2::{self, Ini, Instance, ModState};
use crate::plugins::{self, BASE_MASTERS, CheckReport};
use crate::recipe::{FileSel, ModEntry, Recipe, Target};
use anyhow::Result;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Not installed yet.
    New,
    /// Installed, but the recipe now asks for different files or choices.
    Update,
    Installed,
    /// Off in the recipe.
    Disabled,
    /// A manual step not marked done.
    Todo,
    Done,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileView {
    pub name: String,
    pub file_name: Option<String>,
    pub version: Option<String>,
    pub size: Option<u64>,
    /// The local archive exists or the exact source has an intact cache entry.
    pub downloaded: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModView {
    pub name: String,
    pub category: Option<String>,
    pub target: Target,
    pub enabled: bool,
    pub why: Option<String>,
    pub steps: Option<String>,
    pub nexus: Option<u64>,
    pub url: Option<String>,
    pub archive: Option<String>,
    pub subdir: Option<String>,
    pub fomod: BTreeMap<String, Vec<String>>,
    pub nexus_name: Option<String>,
    pub author: Option<String>,
    pub version: Option<String>,
    pub files: Vec<FileView>,
    /// Plugins in the installed mod folder.
    pub plugins: Vec<String>,
    pub status: Status,
    /// An install would change this mod's tick in MO2 (it was switched on
    /// or off in the recipe, or by hand in MO2).
    pub changed: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackView {
    pub name: String,
    pub description: Option<String>,
    pub path: PathBuf,
    /// A lock that matches the recipe exists, so sizes and versions are
    /// current. Without one, Install plans first.
    pub planned: bool,
    /// The pack the instance last had installed in full, if any.
    pub installed_pack: Option<String>,
    pub mods: Vec<ModView>,
}

/// A pack's mods with their status in `inst` (all new without an instance).
/// A stale lock still supplies names, versions and sizes for mods it has.
pub fn pack(recipe_path: &Path, inst: Option<&Instance>, profile: Option<&str>) -> Result<PackView> {
    let recipe = Recipe::load(recipe_path)?;
    let lp = lock::lock_path(recipe_path);
    let lock = if lp.is_file() { Lock::load(&lp).ok() } else { None };
    let planned = match &lock {
        Some(l) => !l.is_stale(recipe_path)?,
        None => false,
    };
    let by_name: HashMap<String, &LockedMod> =
        lock.iter().flat_map(|l| &l.mods).map(|m| (m.name.to_lowercase(), m)).collect();

    let state = match inst {
        Some(i) => State::load(i)?,
        None => State::default(),
    };
    let modlist: HashMap<String, ModState> = match inst.map(|i| i.profile(profile)) {
        Some(Ok(p)) => p.modlist()?.into_iter().map(|e| (e.name.to_lowercase(), e.state)).collect(),
        _ => HashMap::new(),
    };

    let fomod_stale = match (&lock, inst) {
        (Some(l), Some(i)) => apply::stale_fomod_mods(l, &state, i, profile, false),
        _ => HashSet::new(),
    };

    let mods = recipe
        .mods
        .iter()
        .map(|m| {
            let key = m.name.to_lowercase();
            let locked = by_name.get(&key).copied();
            let safe_name = crate::paths::check_single_name(&m.name, "mod folder name").is_ok();
            let mod_dir = inst.filter(|_| safe_name).map(|i| i.mods_dir.join(&m.name));
            let game_dir = inst.and_then(|i| i.game_path.as_deref());
            let status = status(m, locked, &state, mod_dir.as_deref(), game_dir, planned, fomod_stale.contains(&key));
            let ticked = modlist.get(&key).copied();
            let changed = m.target == Target::Data
                && match (m.enabled, ticked) {
                    (true, Some(s)) => status == Status::Installed && s != ModState::Enabled,
                    (true, None) => status == Status::Installed,
                    (false, Some(s)) => s == ModState::Enabled,
                    (false, None) => false,
                };
            let plugins = match (&mod_dir, m.target) {
                (Some(d), Target::Data) => plugins::list_in(d)
                    .iter()
                    .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .collect(),
                _ => Vec::new(),
            };
            ModView {
                name: m.name.clone(),
                category: m.category.clone(),
                target: m.target,
                enabled: m.enabled,
                why: m.why.clone(),
                steps: m.steps.clone(),
                nexus: m.nexus,
                url: m.url.clone(),
                archive: m.archive.clone(),
                subdir: m.subdir.clone(),
                fomod: m.fomod.clone(),
                nexus_name: locked.and_then(|l| l.nexus_name.clone()),
                author: locked.and_then(|l| l.author.clone()),
                version: locked.and_then(|l| l.version.clone()),
                files: files(m, locked, inst),
                plugins,
                status,
                changed,
                warnings: locked.map(|l| l.warnings.clone()).unwrap_or_default(),
            }
        })
        .collect();

    Ok(PackView {
        name: recipe.pack.name,
        description: recipe.pack.description,
        path: recipe_path.to_path_buf(),
        planned,
        installed_pack: state.pack,
        mods,
    })
}

fn entry_matches_lock(m: &ModEntry, l: &LockedMod) -> bool {
    if m.target != l.target || m.nexus != l.nexus_mod || m.subdir != l.subdir || m.fomod != l.fomod {
        return false;
    }
    if let Some(u) = &m.url {
        return l.files.len() == 1 && l.files[0].url.as_deref() == Some(u.as_str());
    }
    if let Some(a) = &m.archive {
        let base = Path::new(a).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return l.files.len() == 1 && l.files[0].local.is_some() && l.files[0].file_name.eq_ignore_ascii_case(&base);
    }
    if m.nexus.is_some()
        && let Some(prev_files) = &l.nexus_files
    {
        return prev_files == &m.files && !l.files.is_empty();
    }
    if m.files.is_empty() {
        return l.files.len() == 1;
    }
    if m.files.len() != l.files.len() {
        return false;
    }
    m.files.iter().zip(&l.files).all(|(sel, lf)| match sel {
        FileSel::Id(id) => lf.file_id == Some(*id),
        FileSel::Name(n) => lf.display_name.to_lowercase().contains(&n.to_lowercase()),
    })
}

fn status(
    m: &ModEntry,
    locked: Option<&LockedMod>,
    state: &State,
    mod_dir: Option<&Path>,
    game_dir: Option<&Path>,
    planned: bool,
    fomod_stale: bool,
) -> Status {
    let key = m.name.to_lowercase();
    if m.target == Target::Manual {
        return if !m.enabled {
            Status::Disabled
        } else if state.steps_done.contains(&key) {
            Status::Done
        } else {
            Status::Todo
        };
    }
    if !m.enabled {
        return Status::Disabled;
    }
    let Some(rec) = state.mods.get(&key) else { return Status::New };
    if m.target == Target::Data && !mod_dir.is_some_and(Path::is_dir) {
        return Status::New;
    }
    if m.target == Target::GameRoot
        && !game_dir.is_some_and(|g| rec.root_files.iter().all(|rel| crate::paths::find_ci(g, rel).is_some()))
    {
        return Status::New;
    }
    let Some(l) = locked else {
        return Status::Update;
    };
    if !planned && !entry_matches_lock(m, l) {
        return Status::Update;
    }
    if l.fingerprint() != rec.fingerprint || l.target != rec.target {
        return Status::Update;
    }
    let stale_local = l.files.iter().any(|f| {
        let Some(path) = &f.local else { return false };
        if f.sha256.is_none() {
            return true;
        }
        match fs::metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => true,
            Ok(_) => crate::lock::archive_sha256(path).ok().as_ref() != f.sha256.as_ref(),
        }
    });
    if stale_local || fomod_stale { Status::Update } else { Status::Installed }
}

fn files(m: &ModEntry, locked: Option<&LockedMod>, inst: Option<&Instance>) -> Vec<FileView> {
    if let Some(l) = locked {
        return l
            .files
            .iter()
            .map(|f| FileView {
                name: f.display_name.clone(),
                file_name: Some(f.file_name.clone()),
                version: f.version.clone(),
                size: f.size,
                downloaded: f
                    .local
                    .as_ref()
                    .map(|p| p.is_file())
                    .unwrap_or_else(|| inst.is_some_and(|i| crate::apply::archive_cached(l, f, i))),
            })
            .collect();
    }
    m.files
        .iter()
        .map(|f| FileView {
            name: match f {
                FileSel::Name(n) => n.clone(),
                FileSel::Id(_) => f.to_string(),
            },
            file_name: None,
            version: None,
            size: None,
            downloaded: false,
        })
        .collect()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRow {
    pub name: String,
    /// Where it comes from: a mod folder name, "Game" or "Overwrite".
    pub from: String,
    pub masters: Vec<String>,
    pub active: bool,
    pub master: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginsView {
    pub profile: String,
    /// In load order, active or not.
    pub plugins: Vec<PluginRow>,
    /// One line per problem; empty when the load order is consistent.
    pub problems: Vec<String>,
    /// `apply::fix_order` would clear at least one of the problems.
    pub fixable: bool,
    pub warnings: Vec<String>,
}

pub fn plugins(inst: &Instance, profile: Option<&str>) -> Result<PluginsView> {
    let health = apply::health(inst, profile)?;
    let prof = inst.profile(profile)?;
    let modlist = prof.modlist()?;
    let (infos, _) = apply::collect_plugins(inst, &modlist);
    let active: HashSet<String> = prof.active_plugins()?.iter().map(|p| p.to_lowercase()).collect();
    let mut order = prof.load_order()?;
    let mut seen: HashSet<String> = order.iter().map(|p| p.to_lowercase()).collect();
    for p in prof.active_plugins()? {
        if seen.insert(p.to_lowercase()) {
            order.push(p);
        }
    }
    let game_data = inst.game_data();
    let rows = order
        .into_iter()
        .filter_map(|name| {
            let info = infos.get(&name.to_lowercase())?;
            let from = if let Ok(rel) = info.path.strip_prefix(&inst.mods_dir) {
                rel.components().next().map(|c| c.as_os_str().to_string_lossy().into_owned()).unwrap_or_default()
            } else if game_data.as_ref().is_some_and(|g| info.path.starts_with(g)) {
                "Game".into()
            } else {
                "Overwrite".into()
            };
            Some(PluginRow {
                active: active.contains(&name.to_lowercase()),
                master: info.is_master,
                masters: info.masters.clone(),
                from,
                name: info.name.clone(),
            })
        })
        .collect();
    Ok(PluginsView {
        profile: health.profile,
        plugins: rows,
        problems: problem_lines(&health.plugins),
        fixable: fixable(&health.plugins),
        warnings: health.warnings,
    })
}

/// Whether writing the load order again would help: a master in the wrong
/// place, or an installed official DLC that is not ticked.
fn fixable(c: &CheckReport) -> bool {
    !c.misordered.is_empty()
        || !c.master_after_plugin.is_empty()
        || c.inactive_masters.iter().any(|(_, m)| BASE_MASTERS.iter().any(|b| b.eq_ignore_ascii_case(m)))
}

pub fn problem_lines(c: &CheckReport) -> Vec<String> {
    let mut out = Vec::new();
    for (p, m) in &c.missing_masters {
        out.push(format!("{p} needs {m}, which is not in the game's Data folder or any enabled mod."));
    }
    for (p, m) in &c.inactive_masters {
        out.push(format!("{p} needs {m}, which is installed but not ticked."));
    }
    for (p, m) in &c.misordered {
        out.push(format!("{p} loads before its master {m}."));
    }
    for (p, m) in &c.master_after_plugin {
        out.push(format!("{m} is a master file and must load before {p}."));
    }
    for (p, why) in &c.unreadable {
        out.push(format!("{p} could not be read: {why}"));
    }
    out
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameView {
    pub path: Option<PathBuf>,
    /// MO2's `game_edition`: "Steam", "GOG", "Epic Games Store"...
    pub store: Option<String>,
    /// FalloutNV.exe has the 4GB (large address aware) flag. None when the
    /// executable could not be read.
    pub patched_4gb: Option<bool>,
    /// xNVSE version from nvse_1_4.dll, when it is in the game folder.
    pub xnvse: Option<String>,
    pub dlc: usize,
    pub dlc_total: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Mo2View {
    pub instance: String,
    pub path: PathBuf,
    pub version: Option<String>,
    pub profile: String,
    pub profiles: Vec<String>,
    pub running: bool,
    /// The profile keeps its own saves, so the saves in My Games stay untouched.
    pub profile_saves: bool,
    pub exe: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
pub struct SetupView {
    pub game: GameView,
    pub mo2: Mo2View,
}

pub fn setup(inst: &Instance, profile: Option<&str>) -> Result<SetupView> {
    let ini = Ini::parse(&fs::read_to_string(&inst.ini_path).unwrap_or_default());
    let prof = inst.profile(profile)?;
    let game = inst.game_path.clone();
    let data = inst.game_data();
    let dlc = data
        .as_ref()
        .map(|d| BASE_MASTERS[1..].iter().filter(|m| crate::paths::child_ci(d, m).is_some()).count())
        .unwrap_or(0);
    let exe = game.as_ref().and_then(|g| crate::paths::child_ci(g, "FalloutNV.exe"));
    let dll = game.as_ref().and_then(|g| crate::paths::child_ci(g, "nvse_1_4.dll"));
    let settings = Ini::parse(&fs::read_to_string(prof.dir.join("settings.ini")).unwrap_or_default());
    let mut profiles: Vec<String> = fs::read_dir(&inst.profiles_dir)
        .map(|rd| {
            rd.flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()
        })
        .unwrap_or_default();
    profiles.sort();
    let inst_dir = inst.ini_path.parent().unwrap_or(&inst.base_dir);
    Ok(SetupView {
        game: GameView {
            path: game,
            store: ini.get("General", "game_edition").map(String::from),
            patched_4gb: exe.and_then(|e| large_address_aware(&e)),
            xnvse: dll.and_then(|d| file_version(&d)),
            dlc,
            dlc_total: BASE_MASTERS.len() - 1,
        },
        mo2: Mo2View {
            instance: inst_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            path: inst_dir.to_path_buf(),
            version: ini.get("General", "version").map(String::from),
            profile: prof.name,
            profiles,
            running: mo2::mo2_running(),
            profile_saves: settings.get("General", "LocalSaves").is_some_and(|v| v.eq_ignore_ascii_case("true")),
            exe: mo2_exe(inst),
        },
    })
}

/// The large-address-aware bit in a PE header (what the 4GB patcher sets).
pub fn large_address_aware(exe: &Path) -> Option<bool> {
    let mut head = vec![0u8; 4096];
    let n = std::io::Read::read(&mut fs::File::open(exe).ok()?, &mut head).ok()?;
    head.truncate(n);
    let pe = u32::from_le_bytes(head.get(0x3c..0x40)?.try_into().ok()?) as usize;
    if head.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    let flags = u16::from_le_bytes(head.get(pe + 22..pe + 24)?.try_into().ok()?);
    Some(flags & 0x0020 != 0)
}

/// A DLL's file version from its VS_FIXEDFILEINFO block, without the Win32
/// version API: "6.4.9" for 6.4.9.0.
pub fn file_version(dll: &Path) -> Option<String> {
    let bytes = fs::read(dll).ok()?;
    let sig = 0xFEEF_04BDu32.to_le_bytes();
    let at = bytes.windows(4).position(|w| w == sig)?;
    let word = |o: usize| -> Option<u32> { Some(u32::from_le_bytes(bytes.get(at + o..at + o + 4)?.try_into().ok()?)) };
    let (ms, ls) = (word(8)?, word(12)?);
    let mut parts = vec![ms >> 16, ms & 0xffff, ls >> 16, ls & 0xffff];
    while parts.len() > 2 && parts.last() == Some(&0) {
        parts.pop();
    }
    Some(parts.iter().map(u32::to_string).collect::<Vec<_>>().join("."))
}

/// ModOrganizer.exe for an instance: beside a portable instance, else the
/// MO2 that handles New Vegas nxm links (from the registry and MO2's
/// nxmhandler.ini).
pub fn mo2_exe(inst: &Instance) -> Option<PathBuf> {
    let dir = inst.ini_path.parent()?;
    if let Some(p) = crate::paths::child_ci(dir, "ModOrganizer.exe") {
        return Some(p);
    }
    let handler = nxm_handler()?;
    let hdir = handler.parent()?;
    let ini = Ini::parse(&fs::read_to_string(hdir.join("nxmhandler.ini")).unwrap_or_default());
    let size: usize = ini.get("handlers", "size").and_then(|s| s.parse().ok()).unwrap_or(0);
    for i in 1..=size {
        let games = ini.get("handlers", &format!("{i}\\games")).unwrap_or("").to_ascii_lowercase();
        if games.split(',').any(|g| g.trim() == "falloutnv")
            && let Some(exe) = ini.get("handlers", &format!("{i}\\executable")).map(PathBuf::from)
            && exe.is_file()
        {
            return Some(exe);
        }
    }
    crate::paths::child_ci(hdir, "ModOrganizer.exe")
}

fn nxm_handler() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let out = mo2::quiet_command_path(&mo2::system32_exe("reg.exe"))
        .args(["query", r"HKCU\Software\Classes\nxm\shell\open\command", "/ve"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|l| l.contains("REG_SZ"))?;
    let value = line.split("REG_SZ").nth(1)?.trim();
    let path = match value.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => value.split_whitespace().next()?,
    };
    Some(PathBuf::from(path)).filter(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply::{Options, apply, mark_step, tests::instance};
    use crate::archive::tests::make_zip;
    use crate::lock::{plan, tests::FakeRemote};

    #[test]
    fn changed_local_archive_is_not_shown_as_current() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let archive = t.path().join("local.zip");
        make_zip(&archive, &[("file.txt", b"first")]);
        let recipe = t.path().join("pack.toml");
        fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='A'\narchive='local.zip'\n").unwrap();
        let (lock, _) = plan(&recipe, &FakeRemote::default()).unwrap();
        lock.save(&lock::lock_path(&recipe)).unwrap();
        apply(&lock, &inst, &FakeRemote::default(), &Options::default(), &|_| {}).unwrap();
        let bytes = fs::read(&archive).unwrap();
        let mut changed = bytes.clone();
        changed[0] ^= 1;
        fs::write(&archive, changed).unwrap();
        let v = pack(&recipe, Some(&inst), None).unwrap();
        assert!(!v.planned);
        assert_eq!(v.mods[0].status, Status::Update);
    }

    #[test]
    fn statuses_follow_the_instance() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let arch = t.path().join("archives");
        fs::create_dir_all(&arch).unwrap();
        make_zip(&arch.join("a.zip"), &[("a.txt", b"a")]);
        make_zip(&arch.join("b.zip"), &[("b.txt", b"b")]);
        let mut r = FakeRemote::default();
        r.add(1, "A", vec![(11, "A", "a.zip", Some(arch.join("a.zip")))]);
        r.add(2, "B", vec![(21, "B", "b.zip", Some(arch.join("b.zip")))]);
        let recipe = t.path().join("pack.toml");
        let text = "[pack]\nname = \"P\"\n\n[[mod]]\nname = \"A\"\nnexus = 1\ncategory = \"Fixes\"\n\n\
                    [[mod]]\nname = \"B\"\nnexus = 2\n\n[[mod]]\nname = \"Step\"\ntarget = \"manual\"\nsteps = \"Do it.\"\n";
        fs::write(&recipe, text).unwrap();

        let v = pack(&recipe, Some(&inst), None).unwrap();
        assert!(!v.planned);
        let st: Vec<Status> = v.mods.iter().map(|m| m.status).collect();
        assert_eq!(st, [Status::New, Status::New, Status::Todo]);
        assert_eq!(v.mods[0].category.as_deref(), Some("Fixes"));

        let (lock, _) = plan(&recipe, &r).unwrap();
        lock.save(&lock::lock_path(&recipe)).unwrap();
        apply(&lock, &inst, &r, &Options::default(), &|_| {}).unwrap();
        mark_step(&inst, "Step", true).unwrap();
        let v = pack(&recipe, Some(&inst), None).unwrap();
        assert!(v.planned);
        assert_eq!(v.installed_pack.as_deref(), Some("P"));
        let st: Vec<Status> = v.mods.iter().map(|m| m.status).collect();
        assert_eq!(st, [Status::Installed, Status::Installed, Status::Done]);
        assert!(v.mods[0].files[0].downloaded && v.mods[0].files[0].size.is_some());
        assert!(v.mods.iter().all(|m| !m.changed));

        // Switched off in the recipe: still ticked in MO2 until the next install.
        crate::recipe::set_enabled(&recipe, "B", false).unwrap();
        let v = pack(&recipe, Some(&inst), None).unwrap();
        assert!(!v.planned);
        assert_eq!(v.mods[1].status, Status::Disabled);
        assert!(v.mods[1].changed);

        // Editing a mod without replanning shows Update, and removing lock shows Update rather than Installed.
        fs::write(
            &recipe,
            "[pack]\nname = \"P\"\n\n[[mod]]\nname = \"A\"\nnexus = 1\nsubdir = \"Opt\"\ncategory = \"Fixes\"\n\n\
             [[mod]]\nname = \"B\"\nnexus = 2\n\n[[mod]]\nname = \"Step\"\ntarget = \"manual\"\nsteps = \"Do it.\"\n",
        )
        .unwrap();
        let v2 = pack(&recipe, Some(&inst), None).unwrap();
        assert_eq!(v2.mods[0].status, Status::Update);
        fs::remove_file(lock::lock_path(&recipe)).unwrap();
        let v3 = pack(&recipe, Some(&inst), None).unwrap();
        assert_eq!(v3.mods[0].status, Status::Update);
    }

    #[test]
    fn plugins_say_where_they_come_from() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let v = plugins(&inst, None).unwrap();
        let names: Vec<(&str, &str, bool)> =
            v.plugins.iter().map(|p| (p.name.as_str(), p.from.as_str(), p.active)).collect();
        assert_eq!(names, [("FalloutNV.esm", "Game", true), ("User.esp", "User Mod", true)]);
        assert!(v.problems.is_empty());
    }

    #[test]
    fn reads_pe_flag_and_version() {
        let t = tempfile::tempdir().unwrap();
        let mut exe = vec![0u8; 0x200];
        exe[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        exe[0x80..0x84].copy_from_slice(b"PE\0\0");
        exe[0x80 + 22..0x80 + 24].copy_from_slice(&0x0122u16.to_le_bytes());
        let p = t.path().join("FalloutNV.exe");
        fs::write(&p, &exe).unwrap();
        assert_eq!(large_address_aware(&p), Some(true));
        exe[0x80 + 22..0x80 + 24].copy_from_slice(&0x0102u16.to_le_bytes());
        fs::write(&p, &exe).unwrap();
        assert_eq!(large_address_aware(&p), Some(false));

        let mut dll = vec![0u8; 64];
        dll.extend_from_slice(&0xFEEF_04BDu32.to_le_bytes());
        dll.extend_from_slice(&0x0001_0000u32.to_le_bytes());
        dll.extend_from_slice(&((6u32 << 16) | 4).to_le_bytes());
        dll.extend_from_slice(&(9u32 << 16).to_le_bytes());
        let d = t.path().join("nvse_1_4.dll");
        fs::write(&d, &dll).unwrap();
        assert_eq!(file_version(&d).as_deref(), Some("6.4.9"));
    }

    #[test]
    fn removing_file_selector_on_stale_lock_marks_mod_for_update() {
        let t = tempfile::tempdir().unwrap();
        let inst = instance(t.path());
        let arch = t.path().join("archives");
        fs::create_dir_all(&arch).unwrap();
        make_zip(&arch.join("opt.zip"), &[("opt.txt", b"opt")]);
        let mut r = FakeRemote::default();
        r.add(1, "A", vec![(11, "Main", "main.zip", None), (12, "Optional", "opt.zip", Some(arch.join("opt.zip")))]);
        let recipe = t.path().join("pack.toml");
        fs::write(&recipe, "[pack]\nname = \"P\"\n\n[[mod]]\nname = \"A\"\nnexus = 1\nfiles = [\"Optional\"]\n")
            .unwrap();

        let (lock, _) = plan(&recipe, &r).unwrap();
        lock.save(&lock::lock_path(&recipe)).unwrap();
        apply(&lock, &inst, &r, &Options::default(), &|_| {}).unwrap();
        let v1 = pack(&recipe, Some(&inst), None).unwrap();
        assert_eq!(v1.mods[0].status, Status::Installed);

        // Removing `files = ["Optional"]` back to empty makes the lock stale;
        // `nexus_files` ensures the mod is shown as Update instead of Installed.
        fs::write(&recipe, "[pack]\nname = \"P\"\n\n[[mod]]\nname = \"A\"\nnexus = 1\n").unwrap();
        let v2 = pack(&recipe, Some(&inst), None).unwrap();
        assert!(!v2.planned);
        assert_eq!(v2.mods[0].status, Status::Update);
    }
}
