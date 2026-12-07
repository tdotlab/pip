//! Plugin files (.esm/.esp): headers, load order, file dates, and sanity
//! checks.
//!
//! New Vegas loads master-flagged files before the rest, and every plugin
//! must load after its masters. Pip keeps the user's existing order where it
//! can, appends new plugins in recipe order, and then fixes only what has to
//! move (a stable topological sort). It is not LOOT; it never reorders on
//! taste, only on hard requirements.
//!
//! The order is also recorded in the plugin files' modification times, which
//! is what the game goes by. MO2 rewrites them from its load order on every
//! launch and, reading a profile, can take its order from them, so writing
//! `loadorder.txt` alone does not hold: a mod that ships a plugin dated 1999
//! jumps back above the DLC.

use anyhow::{Context, Result};
use esplugin::{GameId, ParseOptions, Plugin};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Vanilla masters in the order the game expects them.
pub const BASE_MASTERS: &[&str] = &[
    "FalloutNV.esm",
    "DeadMoney.esm",
    "HonestHearts.esm",
    "OldWorldBlues.esm",
    "LonesomeRoad.esm",
    "GunRunnersArsenal.esm",
    "ClassicPack.esm",
    "MercenaryPack.esm",
    "TribalPack.esm",
    "CaravanPack.esm",
];

/// Tale of Two Wastelands base masters that follow the New Vegas base masters when present.
pub const TTW_BASE_MASTERS: &[&str] = &[
    "Fallout3.esm",
    "Anchorage.esm",
    "ThePitt.esm",
    "BrokenSteel.esm",
    "PointLookout.esm",
    "Zeta.esm",
    "TaleOfTwoWastelands.esm",
    "YUPTTW.esm",
];

/// Above this many active plugins, warn (the engine's practical limit with
/// open file handles is lower than 255; Mod Limit Fix raises it).
pub const SOFT_LIMIT: usize = 139;
pub const HARD_LIMIT: usize = 255;

#[derive(Debug, Clone, Serialize)]
pub struct PluginInfo {
    pub name: String,
    pub path: PathBuf,
    pub is_master: bool,
    pub masters: Vec<String>,
}

pub fn is_plugin_name(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.ends_with(".esm") || l.ends_with(".esp")
}

pub fn read(path: &Path) -> Result<PluginInfo> {
    let mut p = Plugin::new(GameId::FalloutNV, path);
    p.parse_file(ParseOptions::header_only())
        .with_context(|| format!("reading plugin header of {}", path.display()))?;
    Ok(PluginInfo {
        name: path.file_name().unwrap().to_string_lossy().into_owned(),
        path: path.to_path_buf(),
        // The .esm extension counts too: the engine treats it as a master.
        is_master: p.is_master_file() || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("esm")),
        masters: p.masters().with_context(|| format!("reading masters of {}", path.display()))?,
    })
}

/// Plugins at the top level of a folder (a mod folder or game Data).
pub fn list_in(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && is_plugin_name(&p.file_name().unwrap().to_string_lossy()))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// The date MO2 gives the plugin at `position` (counted over the whole load
/// order, ticked or not): 2000-01-01 00:00 UTC plus one day per place.
pub fn file_time(position: usize) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(946_684_800 + position as u64 * 86_400)
}

/// Set a file's modification time and nothing else. Works on read-only files
/// on Windows, where only the right to write attributes is asked for.
pub fn set_modified(path: &Path, to: SystemTime) -> std::io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
        o.access_mode(FILE_WRITE_ATTRIBUTES);
    }
    #[cfg(not(windows))]
    o.write(true);
    o.open(path)?.set_modified(to)
}

/// Order `plugins` (case-insensitive names). `preferred` is the starting
/// order: the existing load order followed by new plugins in recipe order.
/// Anything not in `preferred` goes last, alphabetically.
pub fn order(plugins: &[PluginInfo], preferred: &[String]) -> Vec<String> {
    let rank: HashMap<String, usize> = preferred.iter().enumerate().map(|(i, n)| (n.to_lowercase(), i)).collect();
    let base_rank = |n: &str| {
        BASE_MASTERS
            .iter()
            .position(|b| b.eq_ignore_ascii_case(n))
            .or_else(|| TTW_BASE_MASTERS.iter().position(|b| b.eq_ignore_ascii_case(n)).map(|i| BASE_MASTERS.len() + i))
    };
    let key = |p: &PluginInfo| -> (u8, usize, usize, String) {
        let l = p.name.to_lowercase();
        match base_rank(&p.name) {
            Some(b) => (0, b, 0, l),
            None => (if p.is_master { 1 } else { 2 }, 0, *rank.get(&l).unwrap_or(&usize::MAX), l),
        }
    };
    let mut items: Vec<&PluginInfo> = plugins.iter().collect();
    items.sort_by_key(|p| key(p));
    // Stable topological sort: repeatedly take the first plugin (in the
    // preferred order) whose masters are all placed or not present.
    let present: HashSet<String> = items.iter().map(|p| p.name.to_lowercase()).collect();
    let mut placed: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    let mut remaining = items;
    while !remaining.is_empty() {
        let idx = remaining
            .iter()
            .position(|p| {
                p.masters.iter().all(|m| {
                    let m = m.to_lowercase();
                    placed.contains(&m) || !present.contains(&m) || m == p.name.to_lowercase()
                })
            })
            .unwrap_or(0); // A master cycle: give up on that one, keep going.
        let p = remaining.remove(idx);
        placed.insert(p.name.to_lowercase());
        out.push(p.name.clone());
    }
    out
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct CheckReport {
    pub active_count: usize,
    /// Masters that are nowhere pipmod looks: game Data, enabled mods, overwrite.
    pub missing_masters: Vec<(String, String)>,
    /// Masters whose file is there but which are not ticked (often DLC).
    pub inactive_masters: Vec<(String, String)>,
    pub misordered: Vec<(String, String)>,
    /// Master-flagged plugins loaded after a non-master plugin: (non_master, master).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub master_after_plugin: Vec<(String, String)>,
    pub unreadable: Vec<(String, String)>,
    pub warnings: Vec<String>,
}

impl CheckReport {
    pub fn is_clean(&self) -> bool {
        self.missing_masters.is_empty()
            && self.inactive_masters.is_empty()
            && self.misordered.is_empty()
            && self.master_after_plugin.is_empty()
            && self.unreadable.is_empty()
    }
}

/// Check the active plugins, in load order, against their headers.
/// `infos` maps lowercase name to header; names missing from it are
/// reported as unreadable.
pub fn check(active_in_order: &[String], infos: &HashMap<String, PluginInfo>) -> CheckReport {
    let mut r = CheckReport { active_count: active_in_order.len(), ..Default::default() };
    let pos: HashMap<String, usize> = active_in_order.iter().enumerate().map(|(i, n)| (n.to_lowercase(), i)).collect();
    let mut first_non_master: Option<&str> = None;
    for (i, name) in active_in_order.iter().enumerate() {
        let Some(info) = infos.get(&name.to_lowercase()) else {
            r.unreadable.push((name.clone(), "plugin file not found in game Data or any enabled mod".into()));
            continue;
        };
        if info.is_master {
            if let Some(esp) = first_non_master {
                r.master_after_plugin.push((esp.to_string(), info.name.clone()));
            }
        } else if first_non_master.is_none() {
            first_non_master = Some(&info.name);
        }
        for m in &info.masters {
            match pos.get(&m.to_lowercase()) {
                None if infos.contains_key(&m.to_lowercase()) => r.inactive_masters.push((name.clone(), m.clone())),
                None => r.missing_masters.push((name.clone(), m.clone())),
                Some(mp) if *mp > i => r.misordered.push((name.clone(), m.clone())),
                _ => {}
            }
        }
    }
    if r.active_count > HARD_LIMIT {
        r.warnings.push(format!("{} active plugins; the engine cannot load more than {HARD_LIMIT}", r.active_count));
    } else if r.active_count > SOFT_LIMIT {
        r.warnings.push(format!(
            "{} active plugins; above about {SOFT_LIMIT} the game needs Mod Limit Fix (VNV installs it)",
            r.active_count
        ));
    }
    r
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Write a minimal Fallout NV plugin header: TES4 record with HEDR,
    /// CNAM and MAST/DATA pairs.
    pub fn write_plugin(path: &Path, master_flag: bool, masters: &[&str]) {
        let mut sub = Vec::new();
        let mut push = |kind: &[u8; 4], data: &[u8]| {
            sub.extend_from_slice(kind);
            sub.extend_from_slice(&(data.len() as u16).to_le_bytes());
            sub.extend_from_slice(data);
        };
        let mut hedr = Vec::new();
        hedr.extend_from_slice(&1.34f32.to_le_bytes());
        hedr.extend_from_slice(&0i32.to_le_bytes());
        hedr.extend_from_slice(&0x800u32.to_le_bytes());
        push(b"HEDR", &hedr);
        push(b"CNAM", b"Pip\0");
        for m in masters {
            let mut z = m.as_bytes().to_vec();
            z.push(0);
            push(b"MAST", &z);
            push(b"DATA", &0u64.to_le_bytes());
        }
        let mut rec = Vec::new();
        rec.extend_from_slice(b"TES4");
        rec.extend_from_slice(&(sub.len() as u32).to_le_bytes());
        rec.extend_from_slice(&(if master_flag { 1u32 } else { 0 }).to_le_bytes());
        rec.extend_from_slice(&0u32.to_le_bytes()); // form id
        rec.extend_from_slice(&0u32.to_le_bytes()); // version control
        rec.extend_from_slice(&15u16.to_le_bytes()); // form version
        rec.extend_from_slice(&0u16.to_le_bytes());
        rec.extend_from_slice(&sub);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, rec).unwrap();
    }

    fn info(name: &str, is_master: bool, masters: &[&str]) -> PluginInfo {
        PluginInfo {
            name: name.into(),
            path: PathBuf::new(),
            is_master,
            masters: masters.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn dates_match_mo2s_formula() {
        // MO2: FILETIME (145731 + n) days after 1601; Unix starts 11644473600 s later.
        let secs = |n: usize| file_time(n).duration_since(UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(secs(0), 145_731 * 86_400 - 11_644_473_600);
        assert_eq!(secs(3) - secs(0), 3 * 86_400);
    }

    #[test]
    fn reads_synthetic_headers() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("Patch.esp");
        write_plugin(&p, false, &["FalloutNV.esm", "Mod.esm"]);
        let i = read(&p).unwrap();
        assert_eq!(i.masters, vec!["FalloutNV.esm", "Mod.esm"]);
        assert!(!i.is_master);
        let m = t.path().join("Flagged.esp");
        write_plugin(&m, true, &[]);
        assert!(read(&m).unwrap().is_master);
    }

    #[test]
    fn orders_masters_first_and_respects_dependencies() {
        let ps = vec![
            info("Patch.esp", false, &["FalloutNV.esm", "Later.esp"]),
            info("Later.esp", false, &["FalloutNV.esm"]),
            info("User.esp", false, &[]),
            info("Big.esm", true, &["FalloutNV.esm"]),
            info("DeadMoney.esm", true, &["FalloutNV.esm"]),
            info("FalloutNV.esm", true, &[]),
        ];
        let preferred = vec!["User.esp".to_string(), "Patch.esp".into(), "Later.esp".into(), "Big.esm".into()];
        let o = order(&ps, &preferred);
        assert_eq!(o, vec!["FalloutNV.esm", "DeadMoney.esm", "Big.esm", "User.esp", "Later.esp", "Patch.esp"]);
    }

    #[test]
    fn check_tells_an_unticked_master_from_a_missing_one() {
        let infos: HashMap<String, PluginInfo> =
            [info("DeadMoney.esm", true, &[]), info("A.esp", false, &["DeadMoney.esm", "Gone.esm"])]
                .into_iter()
                .map(|i| (i.name.to_lowercase(), i))
                .collect();
        let r = check(&["A.esp".to_string()], &infos);
        assert_eq!(r.inactive_masters, vec![("A.esp".to_string(), "DeadMoney.esm".to_string())]);
        assert_eq!(r.missing_masters, vec![("A.esp".to_string(), "Gone.esm".to_string())]);
        assert!(!r.is_clean());
    }

    #[test]
    fn check_finds_missing_and_misordered_masters() {
        let mut infos = HashMap::new();
        for i in
            [info("FalloutNV.esm", true, &[]), info("A.esp", false, &["B.esp", "Gone.esm"]), info("B.esp", false, &[])]
        {
            infos.insert(i.name.to_lowercase(), i);
        }
        let r = check(&["FalloutNV.esm".into(), "A.esp".into(), "B.esp".into(), "Ghost.esp".into()], &infos);
        assert_eq!(r.missing_masters, vec![("A.esp".to_string(), "Gone.esm".to_string())]);
        assert_eq!(r.misordered, vec![("A.esp".to_string(), "B.esp".to_string())]);
        assert_eq!(r.unreadable.len(), 1);
        assert!(!r.is_clean());

        let mut infos2 = infos.clone();
        infos2.insert("late.esm".into(), info("Late.esm", true, &[]));
        let r2 = check(&["FalloutNV.esm".into(), "B.esp".into(), "Late.esm".into()], &infos2);
        assert_eq!(r2.master_after_plugin, vec![("B.esp".to_string(), "Late.esm".to_string())]);
        assert!(!r2.is_clean());
    }

    /// Reads the real game master when a New Vegas install is present.
    #[test]
    fn reads_real_falloutnv_esm_if_installed() {
        let candidates = [
            r"C:\Program Files (x86)\Steam\steamapps\common\Fallout New Vegas\Data\FalloutNV.esm",
            r"D:\SteamLibrary\steamapps\common\Fallout New Vegas\Data\FalloutNV.esm",
        ];
        if let Some(p) = candidates.iter().map(Path::new).find(|p| p.is_file()) {
            let i = read(p).unwrap();
            assert!(i.is_master && i.masters.is_empty());
        }
    }
}
