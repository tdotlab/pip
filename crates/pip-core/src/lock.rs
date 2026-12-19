//! Lock files: a recipe resolved against Nexus into exact files.
//!
//! `pipmod plan` writes `<recipe>.lock.json`. `pipmod apply` installs only
//! from a lock, so what gets installed is exactly what was reviewed. A lock
//! remembers a hash of its recipe; editing the recipe makes the lock stale.

use crate::nexus::{ModInfo, Nexus, NexusFile, select_files};
use crate::recipe::{FileSel, ModEntry, Recipe, Target};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What Pip needs from the outside world. Nexus implements it; tests fake it.
pub trait Remote {
    fn mod_info(&self, mod_id: u64) -> Result<ModInfo>;
    fn mod_files(&self, mod_id: u64) -> Result<Vec<NexusFile>>;
    /// Download a Nexus file to `dest`. `expected` is an exact byte size.
    fn fetch_nexus(&self, mod_id: u64, file_id: u64, dest: &Path, expected: Option<u64>) -> Result<u64>;
    fn fetch_url(&self, url: &str, dest: &Path, expected: Option<u64>) -> Result<u64>;
}

impl Remote for Nexus {
    fn mod_info(&self, mod_id: u64) -> Result<ModInfo> {
        Nexus::mod_info(self, mod_id)
    }
    fn mod_files(&self, mod_id: u64) -> Result<Vec<NexusFile>> {
        Nexus::mod_files(self, mod_id)
    }
    fn fetch_nexus(&self, mod_id: u64, file_id: u64, dest: &Path, expected: Option<u64>) -> Result<u64> {
        let url = self.download_url(mod_id, file_id)?;
        self.download_to(&url, dest, expected, &mut |_| {})
    }
    fn fetch_url(&self, url: &str, dest: &Path, expected: Option<u64>) -> Result<u64> {
        crate::nexus::download(&crate::nexus::plain_agent(), url, dest, expected, &mut |_| {})
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LockedFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<u64>,
    /// Name shown on Nexus (or the file name for other sources).
    pub display_name: String,
    /// Archive file name as stored in MO2's downloads folder.
    pub file_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Exact size in bytes, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Absolute path for `archive` sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<PathBuf>,
    /// Expected SHA-256. Required for local archives; optional for remote files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

pub fn archive_sha256(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).with_context(|| format!("opening archive {}", path.display()))?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockedMod {
    pub name: String,
    pub target: Target,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nexus_mod: Option<u64>,
    /// The mod's title on Nexus, to catch a wrong ID at review time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nexus_name: Option<String>,
    /// The recipe's `files` selectors when this Nexus mod was resolved.
    /// `None` for non-Nexus mods, older locks, or mods that have never been resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nexus_files: Option<Vec<FileSel>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub files: Vec<LockedFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdir: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fomod: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl LockedMod {
    /// Changes whenever anything that affects the installed files changes.
    pub fn fingerprint(&self) -> String {
        let v = serde_json::json!({
            "n": self.nexus_mod, "t": self.target, "f": self.files, "s": self.subdir, "o": self.fomod
        });
        let digest = Sha256::digest(v.to_string().as_bytes());
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn download_bytes(&self) -> u64 {
        self.files.iter().filter_map(|f| f.size).sum()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lock {
    pub format: u32,
    pub pack: String,
    pub recipe_hash: String,
    pub created: String,
    pub mods: Vec<LockedMod>,
}

pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn recipe_hash(text: &str) -> String {
    // Normalize line endings so a git checkout does not make locks stale.
    format!("{:016x}", fnv1a(text.replace("\r\n", "\n").as_bytes()))
}

pub fn lock_path(recipe: &Path) -> PathBuf {
    recipe.with_extension("lock.json")
}

impl Lock {
    pub fn load(path: &Path) -> Result<Lock> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let lock: Lock = serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        if lock.format != 1 {
            bail!("{} has lock format {}; this Pip understands 1", path.display(), lock.format);
        }
        Ok(lock)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self)? + "\n";
        crate::mo2::write_atomic(path, &text)
    }

    /// True when the recipe at `recipe_path` changed since this lock was made.
    pub fn is_stale(&self, recipe_path: &Path) -> Result<bool> {
        let text = std::fs::read_to_string(recipe_path)?;
        if recipe_hash(&text) != self.recipe_hash {
            return Ok(true);
        }
        for f in self.mods.iter().filter(|m| m.enabled && m.target != Target::Manual).flat_map(|m| &m.files) {
            if let Some(path) = &f.local {
                if f.sha256.is_none() {
                    return Ok(true);
                }
                match std::fs::metadata(path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e.into()),
                    Ok(_) if f.sha256.as_ref() != Some(&archive_sha256(path)?) => return Ok(true),
                    Ok(_) => {}
                }
            }
        }
        Ok(false)
    }

    pub fn total_download_bytes(&self) -> u64 {
        self.mods.iter().filter(|m| m.enabled).map(LockedMod::download_bytes).sum()
    }
}

fn url_file_name(url: &str) -> Option<String> {
    let without_query = url.split(['?', '#']).next()?;
    let after_scheme = without_query.strip_prefix("https://").or_else(|| without_query.strip_prefix("http://"))?;
    let (_authority, path) = after_scheme.split_once('/')?;
    let last = path.rsplit('/').next()?;
    if last.is_empty() || !last.contains('.') {
        return None;
    }
    crate::paths::check_single_name(last, "archive file name").ok()?;
    Some(last.to_string())
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            let trimmed = format!(r"\\{rest}");
            if trimmed.len() < 260 {
                return PathBuf::from(trimmed);
            }
        } else if let Some(rest) = s.strip_prefix(r"\\?\")
            && rest.len() < 260
        {
            return PathBuf::from(rest);
        }
    }
    path
}

fn canonicalize_missing(path: &Path) -> Option<PathBuf> {
    let mut suffix = Vec::new();
    let mut cur = path;
    loop {
        let probe = if cur.as_os_str().is_empty() { Path::new(".") } else { cur };
        if let Ok(mut out) = probe.canonicalize() {
            for part in suffix.into_iter().rev() {
                match part {
                    std::path::Component::Normal(name) => out.push(name),
                    std::path::Component::CurDir => {}
                    std::path::Component::ParentDir => {
                        if !out.pop() {
                            return None;
                        }
                    }
                    _ => return None,
                }
            }
            return Some(strip_verbatim(out));
        }
        let last = cur.components().next_back()?;
        suffix.push(last);
        cur = cur.parent()?;
    }
}

fn same_local_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        let mut ac = a.components();
        let mut bc = b.components();
        loop {
            match (ac.next(), bc.next()) {
                (None, None) => return true,
                (Some(x), Some(y)) => {
                    if x.as_os_str().to_string_lossy().to_lowercase() != y.as_os_str().to_string_lossy().to_lowercase()
                    {
                        return false;
                    }
                }
                _ => return false,
            }
        }
    } else {
        a == b
    }
}

fn can_reuse_nexus(m: &ModEntry, old: &LockedMod) -> bool {
    if m.nexus.is_none() || old.nexus_mod != m.nexus {
        return false;
    }
    if old.nexus_files.as_deref() != Some(m.files.as_slice()) {
        return false;
    }
    let wants_files = !(m.target == Target::Manual && m.files.is_empty());
    let had_files = !(old.target == Target::Manual && old.nexus_files.as_deref() == Some(&[]));
    if wants_files != had_files {
        return false;
    }
    if wants_files {
        if old.files.is_empty() || !old.files.iter().all(|f| f.file_id.is_some()) {
            return false;
        }
    } else if !old.files.is_empty() {
        return false;
    }
    true
}

fn plan_one(
    m: &ModEntry,
    recipe_dir: &Path,
    remote: &dyn Remote,
    previous: Option<&LockedMod>,
    reuse_nexus: bool,
) -> Result<LockedMod> {
    let mut lm = LockedMod {
        name: m.name.clone(),
        target: m.target,
        enabled: m.enabled,
        nexus_mod: m.nexus,
        nexus_name: None,
        nexus_files: None,
        version: None,
        author: None,
        files: Vec::new(),
        subdir: m.subdir.clone(),
        fomod: m.fomod.clone(),
        steps: m.steps.clone(),
        why: m.why.clone(),
        warnings: Vec::new(),
    };
    if !m.enabled {
        if let Some(old) = previous {
            if old.nexus_mod == m.nexus {
                lm.nexus_name = old.nexus_name.clone();
                lm.version = old.version.clone();
                lm.author = old.author.clone();
                if can_reuse_nexus(m, old) {
                    lm.files = old.files.clone();
                    lm.nexus_files = old.nexus_files.clone();
                    lm.warnings = old.warnings.clone();
                }
            }
            if let Some(a) = &m.archive
                && crate::paths::check_relative(a).is_ok()
                && !crate::paths::components(a).is_empty()
                && old.files.len() == 1
                && let Some(file) = old.files.first()
                && file.sha256.is_some()
                && canonicalize_missing(&recipe_dir.join(a))
                    .as_deref()
                    .is_some_and(|r| file.local.as_deref().is_some_and(|prev| same_local_path(prev, r)))
            {
                lm.files.push(file.clone());
            }
        }
        return Ok(lm);
    }
    if let Some(id) = m.nexus {
        if reuse_nexus && let Some(old) = previous.filter(|old| can_reuse_nexus(m, old)) {
            lm.nexus_name = old.nexus_name.clone();
            lm.nexus_files = old.nexus_files.clone();
            lm.version = old.version.clone();
            lm.author = old.author.clone();
            lm.files = old.files.clone();
            lm.warnings = old.warnings.clone();
            return Ok(lm);
        }
        let info = remote.mod_info(id)?;
        if !info.available {
            bail!("Nexus mod {id} is not available (status: {})", info.status.as_deref().unwrap_or("unknown"));
        }
        if info.adult_content {
            lm.warnings.push("flagged as adult content on Nexus".into());
        }
        lm.nexus_name = info.name.clone();
        lm.version = info.version.clone();
        lm.author = info.author.clone();
        lm.nexus_files = Some(m.files.clone());
        if m.target == Target::Manual && m.files.is_empty() {
            return Ok(lm); // A tool or patcher: the user downloads it by hand.
        }
        let all = remote.mod_files(id)?;
        let chosen = select_files(&all, &m.files)?;
        // Without `files` only the primary download is taken, and a settings
        // file the mod cannot run without is often a second MAIN file.
        if m.files.is_empty() {
            let left: Vec<&str> = all
                .iter()
                .filter(|f| f.is_main() && !chosen.iter().any(|c| c.file_id == f.file_id))
                .map(|f| f.name.as_str())
                .collect();
            if !left.is_empty() {
                lm.warnings
                    .push(format!("other main files not taken: {} (name them in `files` if needed)", left.join(", ")));
            }
        }
        for f in chosen {
            lm.files.push(LockedFile {
                file_id: Some(f.file_id),
                display_name: f.name.clone(),
                file_name: f.file_name.clone(),
                version: f.version.clone(),
                size: f.exact_size(),
                url: None,
                local: None,
                sha256: None,
            });
        }
    } else if let Some(url) = &m.url {
        let file_name = url_file_name(url)
            .ok_or_else(|| anyhow!("cannot tell the archive name from {url}; use an `archive` instead"))?;
        lm.files.push(LockedFile {
            file_id: None,
            display_name: file_name.clone(),
            file_name,
            version: None,
            size: None,
            url: Some(url.clone()),
            local: None,
            sha256: None,
        });
    } else if let Some(a) = &m.archive {
        crate::paths::check_relative(a)?;
        if crate::paths::components(a).is_empty() {
            bail!("archive path is empty");
        }
        let p = recipe_dir.join(a);
        let meta = match std::fs::metadata(&p) {
            Ok(meta) => {
                if !meta.is_file() {
                    bail!("archive {} is not a file", p.display());
                }
                meta
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let resolved = canonicalize_missing(&p);
                let old = previous.and_then(|old| if old.files.len() == 1 { old.files.first() } else { None }).filter(
                    |file| {
                        file.sha256.is_some()
                            && resolved
                                .as_deref()
                                .is_some_and(|r| file.local.as_deref().is_some_and(|prev| same_local_path(prev, r)))
                    },
                );
                if let Some(file) = old {
                    lm.files.push(file.clone());
                    return Ok(lm);
                }
                return Err(e).with_context(|| format!("archive {} not found", p.display()));
            }
            Err(e) => return Err(e).with_context(|| format!("archive {} not found", p.display())),
        };
        let p = strip_verbatim(p.canonicalize().unwrap_or(p));
        let file_name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        lm.files.push(LockedFile {
            file_id: None,
            display_name: file_name.clone(),
            file_name,
            version: None,
            size: Some(meta.len()),
            url: None,
            sha256: Some(archive_sha256(&p)?),
            local: Some(p),
        });
    }
    Ok(lm)
}

/// Resolve every recipe entry. All problems are collected and reported
/// together, so one run shows everything that needs fixing.
pub fn plan(recipe_path: &Path, remote: &dyn Remote) -> Result<(Lock, Vec<String>)> {
    plan_with(recipe_path, remote, false)
}

/// Resolve a recipe while reusing unchanged Nexus mod entries from the
/// existing `<recipe>.lock.json`.
pub fn plan_reusing_lock(recipe_path: &Path, remote: &dyn Remote) -> Result<(Lock, Vec<String>)> {
    plan_with(recipe_path, remote, true)
}

/// True when planning `recipe_path` needs to contact Nexus.
pub fn needs_nexus_plan(recipe_path: &Path, reuse_lock: bool) -> Result<bool> {
    let recipe = Recipe::load(recipe_path)?;
    let previous = if reuse_lock { Lock::load(&lock_path(recipe_path)).ok() } else { None };
    Ok(recipe.mods.iter().any(|m| {
        if !m.enabled || m.nexus.is_none() {
            return false;
        }
        if !reuse_lock {
            return true;
        }
        !previous
            .as_ref()
            .and_then(|lock| lock.mods.iter().find(|old| old.name.eq_ignore_ascii_case(&m.name)))
            .is_some_and(|old| can_reuse_nexus(m, old))
    }))
}

fn plan_with(recipe_path: &Path, remote: &dyn Remote, reuse_nexus: bool) -> Result<(Lock, Vec<String>)> {
    let text = std::fs::read_to_string(recipe_path).with_context(|| format!("reading {}", recipe_path.display()))?;
    let recipe: Recipe = toml::from_str(&text).with_context(|| format!("parsing {}", recipe_path.display()))?;
    let warnings = recipe.validate()?;
    let dir = recipe_path.parent().unwrap_or(Path::new("."));
    let previous = Lock::load(&lock_path(recipe_path)).ok();
    let mut mods = Vec::new();
    let mut errors = Vec::new();
    for m in &recipe.mods {
        let old =
            previous.as_ref().and_then(|lock| lock.mods.iter().find(|old| old.name.eq_ignore_ascii_case(&m.name)));
        match plan_one(m, dir, remote, old, reuse_nexus) {
            Ok(lm) => mods.push(lm),
            Err(e) => errors.push(format!("{} ({}): {e:#}", m.name, m.source_label())),
        }
    }
    if !errors.is_empty() {
        bail!("could not resolve {} mod(s):\n  - {}", errors.len(), errors.join("\n  - "));
    }
    let lock = Lock {
        format: 1,
        pack: recipe.pack.name.clone(),
        recipe_hash: recipe_hash(&text),
        created: crate::paths::timestamp(),
        mods,
    };
    Ok((lock, warnings))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashMap;

    /// In-memory Nexus: mods, files, and archives on disk to "download".
    #[derive(Default)]
    pub struct FakeRemote {
        pub infos: HashMap<u64, ModInfo>,
        pub files: HashMap<u64, Vec<NexusFile>>,
        pub archives: HashMap<u64, PathBuf>,
        pub fetched: std::cell::RefCell<Vec<u64>>,
        pub info_calls: std::cell::RefCell<Vec<u64>>,
        pub file_calls: std::cell::RefCell<Vec<u64>>,
    }

    impl FakeRemote {
        pub fn add(&mut self, mod_id: u64, name: &str, files: Vec<(u64, &str, &str, Option<PathBuf>)>) {
            self.infos.insert(
                mod_id,
                serde_json::from_value(serde_json::json!({
                    "mod_id": mod_id, "name": name, "version": "1.0", "available": true
                }))
                .unwrap(),
            );
            let mut list = Vec::new();
            for (fid, fname, file_name, archive) in files {
                let size = archive.as_ref().map(|p| std::fs::metadata(p).unwrap().len());
                list.push(NexusFile {
                    file_id: fid,
                    name: fname.into(),
                    version: Some("1.0".into()),
                    category_name: Some("MAIN".into()),
                    category_id: Some(1),
                    is_primary: false,
                    size_in_bytes: size,
                    size_kb: None,
                    file_name: file_name.into(),
                    uploaded_timestamp: 0,
                    description: None,
                });
                if let Some(p) = archive {
                    self.archives.insert(fid, p);
                }
            }
            self.files.insert(mod_id, list);
        }
    }

    impl Remote for FakeRemote {
        fn mod_info(&self, mod_id: u64) -> Result<ModInfo> {
            self.info_calls.borrow_mut().push(mod_id);
            self.infos.get(&mod_id).cloned().ok_or_else(|| anyhow!("not found on Nexus (404)"))
        }
        fn mod_files(&self, mod_id: u64) -> Result<Vec<NexusFile>> {
            self.file_calls.borrow_mut().push(mod_id);
            Ok(self.files.get(&mod_id).cloned().unwrap_or_default())
        }
        fn fetch_nexus(&self, _mod_id: u64, file_id: u64, dest: &Path, _e: Option<u64>) -> Result<u64> {
            self.fetched.borrow_mut().push(file_id);
            let src = self.archives.get(&file_id).ok_or_else(|| anyhow!("no archive for {file_id}"))?;
            std::fs::create_dir_all(dest.parent().unwrap())?;
            Ok(std::fs::copy(src, dest)?)
        }
        fn fetch_url(&self, _url: &str, _dest: &Path, _e: Option<u64>) -> Result<u64> {
            bail!("no network in tests")
        }
    }

    #[test]
    fn warns_about_main_files_left_behind() {
        let t = tempfile::tempdir().unwrap();
        let mut r = FakeRemote::default();
        r.add(1, "Tick", vec![(11, "Tick", "a.7z", None), (12, "Tick - INI", "b.7z", None)]);
        r.files.get_mut(&1).unwrap()[0].is_primary = true;
        let recipe = t.path().join("pack.toml");
        let entry = "[pack]
name = \"P\"
[[mod]]
name = \"Tick\"
nexus = 1
why = \"x\"
";
        std::fs::write(&recipe, entry).unwrap();
        let (lock, _) = plan(&recipe, &r).unwrap();
        assert_eq!(lock.mods[0].files.len(), 1);
        assert!(lock.mods[0].warnings[0].contains("Tick - INI"), "{:?}", lock.mods[0].warnings);
        std::fs::write(
            &recipe,
            format!(
                "{entry}files = [\"Tick\"]
"
            ),
        )
        .unwrap();
        assert!(plan(&recipe, &r).unwrap().0.mods[0].warnings.is_empty(), "a named choice is deliberate");
    }

    #[test]
    fn plans_and_reports_all_errors_at_once() {
        let t = tempfile::tempdir().unwrap();
        let mut r = FakeRemote::default();
        r.add(10, "Good Mod", vec![(100, "Good Mod", "good.7z", None)]);
        let recipe = t.path().join("pack.toml");
        std::fs::write(
            &recipe,
            r#"
            [pack]
            name = "t"
            [[mod]]
            name = "Good"
            nexus = 10
            why = "x"
            [[mod]]
            name = "Ghost"
            nexus = 99
            why = "x"
            [[mod]]
            name = "Local"
            archive = "missing.zip"
            why = "x"
            "#,
        )
        .unwrap();
        let err = plan(&recipe, &r).unwrap_err().to_string();
        assert!(err.contains("2 mod(s)") && err.contains("Ghost") && err.contains("Local"), "{err}");

        std::fs::write(&recipe, "[pack]\nname='t'\n[[mod]]\nname='Good'\nnexus=10\nwhy='x'\n").unwrap();
        let (lock, _) = plan(&recipe, &r).unwrap();
        assert_eq!(lock.mods[0].files[0].file_id, Some(100));
        assert_eq!(lock.mods[0].nexus_name.as_deref(), Some("Good Mod"));
        let lp = lock_path(&recipe);
        assert!(lp.ends_with("pack.lock.json"));
        lock.save(&lp).unwrap();
        let back = Lock::load(&lp).unwrap();
        assert!(!back.is_stale(&recipe).unwrap());
        std::fs::write(&recipe, "[pack]\nname='t2'\n").unwrap();
        assert!(back.is_stale(&recipe).unwrap());
    }

    #[test]
    fn deleted_local_archive_reuses_previous_digest_ignoring_windows_case() {
        let t = tempfile::tempdir().unwrap();
        let archives = t.path().join("Archives");
        std::fs::create_dir(&archives).unwrap();
        let disk_archive = archives.join("MyMod.zip");
        std::fs::write(&disk_archive, b"zip-bytes").unwrap();
        let recipe = t.path().join("pack.toml");
        let recipe_archive = if cfg!(windows) { "archives/mymod.zip" } else { "Archives/MyMod.zip" };
        std::fs::write(
            &recipe,
            format!("[pack]\nname = \"One\"\n[[mod]]\nname = \"Local\"\narchive = \"{recipe_archive}\"\nwhy = \"x\"\n"),
        )
        .unwrap();
        let (first, _) = plan(&recipe, &FakeRemote::default()).unwrap();
        let old_file = first.mods[0].files[0].clone();
        first.save(&lock_path(&recipe)).unwrap();

        // Remove both the archive and its directory before replanning after a recipe edit.
        std::fs::remove_file(&disk_archive).unwrap();
        std::fs::remove_dir(&archives).unwrap();
        std::fs::write(
            &recipe,
            format!("[pack]\nname = \"Two\"\n[[mod]]\nname = \"Local\"\narchive = \"{recipe_archive}\"\nwhy = \"x\"\n"),
        )
        .unwrap();
        let (second, _) = plan(&recipe, &FakeRemote::default()).unwrap();
        assert_eq!(second.mods[0].files[0], old_file);
    }

    #[test]
    fn url_names() {
        assert_eq!(url_file_name("https://x.org/a/b/Mod-1.2.7z?dl=1").as_deref(), Some("Mod-1.2.7z"));
        assert_eq!(url_file_name("https://x.org/download"), None);
        assert_eq!(url_file_name("https://example.com"), None);
        assert_eq!(url_file_name("https://example.com/"), None);
        assert_eq!(url_file_name("https://example.com/CON.zip"), None);
    }

    #[test]
    fn rejects_unsafe_archive_paths_in_plan() {
        let t = tempfile::tempdir().unwrap();
        let recipe = t.path().join("pack.toml");
        std::fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='A'\narchive='../../secret.zip'\n").unwrap();
        assert!(plan(&recipe, &FakeRemote::default()).is_err());
        std::fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='A'\narchive='\\\\\\\\attacker\\\\share\\\\x.zip'\n")
            .unwrap();
        assert!(plan(&recipe, &FakeRemote::default()).is_err());
    }

    #[test]
    fn disabled_mods_do_not_require_nexus_or_local_archive_during_plan() {
        let t = tempfile::tempdir().unwrap();
        let recipe = t.path().join("pack.toml");
        std::fs::write(
            &recipe,
            "[pack]\nname='P'\n\
             [[mod]]\nname='GoneNexus'\nnexus=404\nenabled=false\n\
             [[mod]]\nname='MissingLocal'\narchive='gone.zip'\nenabled=false\n",
        )
        .unwrap();
        let (lock, _) = plan(&recipe, &FakeRemote::default()).unwrap();
        assert_eq!(lock.mods.len(), 2);
        assert!(lock.mods.iter().all(|m| !m.enabled && m.files.is_empty()));
    }

    #[test]
    fn disabling_and_reenabling_local_mod_preserves_digest_when_archive_deleted() {
        let t = tempfile::tempdir().unwrap();
        let archive = t.path().join("local.zip");
        std::fs::write(&archive, b"local-archive-bytes").unwrap();
        let recipe = t.path().join("pack.toml");
        std::fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='Local'\narchive='local.zip'\n").unwrap();

        let (lock1, _) = plan(&recipe, &FakeRemote::default()).unwrap();
        let original = lock1.mods[0].files[0].clone();
        lock1.save(&lock_path(&recipe)).unwrap();

        // Source archive disappears, then the user disables and plans the pack.
        std::fs::remove_file(&archive).unwrap();
        std::fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='Local'\narchive='local.zip'\nenabled=false\n")
            .unwrap();
        let (lock2, _) = plan(&recipe, &FakeRemote::default()).unwrap();
        assert_eq!(lock2.total_download_bytes(), 0);
        lock2.save(&lock_path(&recipe)).unwrap();

        // Re-enabling later must still succeed using the preserved digest.
        std::fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='Local'\narchive='local.zip'\nenabled=true\n")
            .unwrap();
        let (lock3, _) = plan(&recipe, &FakeRemote::default()).unwrap();
        assert_eq!(lock3.mods[0].files, vec![original]);
    }

    #[test]
    fn plan_reusing_lock_skips_nexus_for_unchanged_mods_and_toggles() {
        let t = tempfile::tempdir().unwrap();
        let mut r = FakeRemote::default();
        r.add(1, "One", vec![(11, "One", "one.7z", None)]);
        r.add(2, "Two", vec![(21, "Two", "two.7z", None)]);
        r.files.get_mut(&1).unwrap()[0].size_in_bytes = Some(100);
        r.files.get_mut(&2).unwrap()[0].size_in_bytes = Some(200);
        let recipe = t.path().join("pack.toml");
        std::fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='One'\nnexus=1\n[[mod]]\nname='Two'\nnexus=2\n")
            .unwrap();

        let (lock1, _) = plan(&recipe, &r).unwrap();
        let fp1 = lock1.mods[0].fingerprint();
        let files1 = lock1.mods[0].files.clone();
        assert_eq!(lock1.total_download_bytes(), 300);
        lock1.save(&lock_path(&recipe)).unwrap();

        // Toggle mod 1 off.
        std::fs::write(
            &recipe,
            "[pack]\nname='P'\n[[mod]]\nname='One'\nnexus=1\nenabled=false\n[[mod]]\nname='Two'\nnexus=2\n",
        )
        .unwrap();
        assert!(!needs_nexus_plan(&recipe, true).unwrap());
        r.info_calls.borrow_mut().clear();
        r.file_calls.borrow_mut().clear();
        let (lock2, _) = plan_reusing_lock(&recipe, &r).unwrap();
        assert!(r.info_calls.borrow().is_empty());
        assert!(r.file_calls.borrow().is_empty());
        assert_eq!(lock2.mods[0].files, files1);
        assert_eq!(lock2.total_download_bytes(), 200);
        lock2.save(&lock_path(&recipe)).unwrap();

        // Toggle mod 1 back on.
        std::fs::write(
            &recipe,
            "[pack]\nname='P'\n[[mod]]\nname='One'\nnexus=1\nenabled=true\n[[mod]]\nname='Two'\nnexus=2\n",
        )
        .unwrap();
        assert!(!needs_nexus_plan(&recipe, true).unwrap());
        let (lock3, _) = plan_reusing_lock(&recipe, &r).unwrap();
        assert!(r.info_calls.borrow().is_empty());
        assert!(r.file_calls.borrow().is_empty());
        assert_eq!(lock3.mods[0].files, files1);
        assert_eq!(lock3.mods[0].fingerprint(), fp1);
        assert_eq!(lock3.total_download_bytes(), 300);
    }

    #[test]
    fn plan_reusing_lock_refreshes_only_changed_or_added_nexus_mods() {
        let t = tempfile::tempdir().unwrap();
        let mut r = FakeRemote::default();
        r.add(1, "One", vec![(11, "One", "one.7z", None)]);
        r.add(2, "Two", vec![(21, "Two Main", "two.7z", None), (22, "Two Opt", "two-opt.7z", None)]);
        r.files.get_mut(&2).unwrap()[0].is_primary = true;
        r.add(3, "Three", vec![(31, "Three", "three.7z", None)]);
        let recipe = t.path().join("pack.toml");
        std::fs::write(
            &recipe,
            "[pack]\nname='P'\n[[mod]]\nname='One'\nnexus=1\nwhy='old'\n[[mod]]\nname='Two'\nnexus=2\n",
        )
        .unwrap();
        let (lock1, _) = plan(&recipe, &r).unwrap();
        lock1.save(&lock_path(&recipe)).unwrap();

        // Edit mod 1's fomod + why (no Nexus change), edit mod 2's files, add mod 3.
        std::fs::write(
            &recipe,
            "[pack]\nname='P'\n\
             [[mod]]\nname='One'\nnexus=1\nwhy='new'\n[mod.fomod]\nCore=['Full']\n\
             [[mod]]\nname='Two'\nnexus=2\nfiles=['Two Opt']\n\
             [[mod]]\nname='Three'\nnexus=3\n",
        )
        .unwrap();
        assert!(needs_nexus_plan(&recipe, true).unwrap());
        r.info_calls.borrow_mut().clear();
        r.file_calls.borrow_mut().clear();
        let (lock2, _) = plan_reusing_lock(&recipe, &r).unwrap();
        assert_eq!(*r.info_calls.borrow(), vec![2, 3]);
        assert_eq!(*r.file_calls.borrow(), vec![2, 3]);
        assert_eq!(lock2.mods[0].why.as_deref(), Some("new"));
        assert_eq!(lock2.mods[0].fomod.get("Core"), Some(&vec!["Full".to_string()]));
        assert_eq!(lock2.mods[1].files[0].file_id, Some(22));
        assert_eq!(lock2.mods[2].files[0].file_id, Some(31));
    }

    #[test]
    fn plan_reusing_lock_refreshes_legacy_lock_and_selector_or_target_changes() {
        let t = tempfile::tempdir().unwrap();
        let mut r = FakeRemote::default();
        r.add(1, "One", vec![(11, "One Main", "one.7z", None), (12, "Optional", "opt.7z", None)]);
        r.files.get_mut(&1).unwrap()[0].is_primary = true;
        let recipe = t.path().join("pack.toml");

        // Legacy lock without nexus_files forces a refresh and populates nexus_files.
        std::fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='One'\nnexus=1\nfiles=['Optional']\n").unwrap();
        let (mut lock, _) = plan(&recipe, &r).unwrap();
        lock.mods[0].nexus_files = None;
        lock.save(&lock_path(&recipe)).unwrap();
        assert!(needs_nexus_plan(&recipe, true).unwrap());
        r.info_calls.borrow_mut().clear();
        let (lock, _) = plan_reusing_lock(&recipe, &r).unwrap();
        assert_eq!(*r.info_calls.borrow(), vec![1]);
        assert_eq!(lock.mods[0].nexus_files, Some(vec![FileSel::Name("Optional".into())]));
        lock.save(&lock_path(&recipe)).unwrap();

        // Removing files = ["Optional"] back to files = [] refreshes.
        std::fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='One'\nnexus=1\n").unwrap();
        assert!(needs_nexus_plan(&recipe, true).unwrap());
        r.info_calls.borrow_mut().clear();
        let (lock, _) = plan_reusing_lock(&recipe, &r).unwrap();
        assert_eq!(*r.info_calls.borrow(), vec![1]);
        assert_eq!(lock.mods[0].files[0].file_id, Some(11));

        // Switching a Manual Nexus mod (files = []) to Data fetches files.
        std::fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='Tool'\nnexus=1\ntarget='manual'\nsteps='Run it.'\n")
            .unwrap();
        let (manual_lock, _) = plan(&recipe, &r).unwrap();
        assert!(manual_lock.mods[0].files.is_empty());
        manual_lock.save(&lock_path(&recipe)).unwrap();
        std::fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='Tool'\nnexus=1\ntarget='data'\n").unwrap();
        assert!(needs_nexus_plan(&recipe, true).unwrap());
        r.file_calls.borrow_mut().clear();
        let (data_lock, _) = plan_reusing_lock(&recipe, &r).unwrap();
        assert_eq!(*r.file_calls.borrow(), vec![1]);
        assert_eq!(data_lock.mods[0].files[0].file_id, Some(11));
    }

    #[test]
    fn plan_still_refreshes_from_nexus_with_existing_lock() {
        let t = tempfile::tempdir().unwrap();
        let mut r = FakeRemote::default();
        r.add(1, "One", vec![(11, "One", "one.7z", None)]);
        let recipe = t.path().join("pack.toml");
        std::fs::write(&recipe, "[pack]\nname='P'\n[[mod]]\nname='One'\nnexus=1\n").unwrap();
        let (lock1, _) = plan(&recipe, &r).unwrap();
        lock1.save(&lock_path(&recipe)).unwrap();

        assert!(needs_nexus_plan(&recipe, false).unwrap());
        r.info_calls.borrow_mut().clear();
        r.file_calls.borrow_mut().clear();
        let _ = plan(&recipe, &r).unwrap();
        assert_eq!(*r.info_calls.borrow(), vec![1]);
        assert_eq!(*r.file_calls.borrow(), vec![1]);
    }
}
