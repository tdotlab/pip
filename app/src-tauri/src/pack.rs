//! Commands for the pack, the instance and installing: thin wrappers over
//! pip-core. Every disk change still goes through `pip_core::apply`, the
//! recipe edit in `pip_core::recipe`, or Pip's own settings file.

use crate::builder::Builder;
use anyhow::{Context, Result, anyhow, bail};
use pip_core::apply::{self, Options, Report};
use pip_core::config;
use pip_core::lock::{self, Lock, Remote};
use pip_core::mo2::{self, Instance};
use pip_core::nexus::{ModInfo, Nexus, NexusFile};
use pip_core::recipe::{self, Recipe, Target};
use pip_core::view::{self, PackView, PluginsView, SetupView};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, State};

/// The app's own settings: which recipes it knows, which one is open, and
/// which MO2 instance and profile to use (None: the only New Vegas instance,
/// its selected profile).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub packs: Vec<PathBuf>,
    pub current: Option<PathBuf>,
    pub instance: Option<String>,
    pub profile: Option<String>,
}

impl Settings {
    fn path() -> Result<PathBuf> {
        Ok(config::config_dir()?.join("desktop.json"))
    }
    pub fn load() -> Settings {
        Settings::load_checked().unwrap_or_default()
    }
    pub fn load_checked() -> Result<Settings> {
        let p = Settings::path()?;
        match std::fs::read_to_string(&p) {
            Ok(t) => serde_json::from_str(&t).with_context(|| format!("parsing {}", p.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", p.display())),
        }
    }
    fn save(&self) -> Result<()> {
        let p = Settings::path()?;
        std::fs::create_dir_all(p.parent().unwrap())?;
        mo2::write_atomic(&p, &(serde_json::to_string_pretty(self)? + "\n"))
    }
    pub(crate) fn instance(&self) -> Result<Instance> {
        Instance::find(self.instance.as_deref())
    }
    fn current(&self) -> Result<PathBuf> {
        self.current.clone().ok_or_else(|| anyhow!("no pack is open"))
    }
    fn remember(&mut self, path: &Path) {
        if !self.packs.iter().any(|p| p == path) {
            self.packs.push(path.to_path_buf());
        }
        self.current = Some(path.to_path_buf());
    }
}

/// Run blocking work off the async runtime and turn errors into strings
/// for the window.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?.map_err(|e| format!("{e:#}"))
}

pub(crate) fn pack_view(s: &Settings, path: &Path) -> Result<PackView> {
    let inst = s.instance().ok();
    view::pack(path, inst.as_ref(), s.profile.as_deref())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackEntry {
    path: PathBuf,
    name: String,
    mods: usize,
    current: bool,
    installed: bool,
    error: Option<String>,
}

fn packs_from(s: &Settings) -> Result<Vec<PackEntry>> {
    let installed = match s.instance() {
        Ok(i) => apply::State::load(&i)?.pack,
        Err(_) => None,
    };
    Ok(s.packs
        .iter()
        .map(|p| {
            let current = s.current.as_ref() == Some(p);
            match Recipe::load(p) {
                Ok(r) => PackEntry {
                    path: p.clone(),
                    installed: installed.as_deref() == Some(r.pack.name.as_str()),
                    name: r.pack.name,
                    mods: r.mods.len(),
                    current,
                    error: None,
                },
                Err(e) => PackEntry {
                    path: p.clone(),
                    name: p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                    mods: 0,
                    current,
                    installed: false,
                    error: Some(format!("{e:#}")),
                },
            }
        })
        .collect())
}

#[tauri::command]
pub async fn packs() -> Result<Vec<PackEntry>, String> {
    blocking(|| packs_from(&Settings::load())).await
}

#[tauri::command]
pub async fn load_pack() -> Result<Option<PackView>, String> {
    blocking(|| {
        let s = Settings::load();
        match &s.current {
            Some(p) => pack_view(&s, p).map(Some),
            None => Ok(None),
        }
    })
    .await
}

#[tauri::command]
pub async fn select_pack(state: State<'_, Builder>, path: PathBuf) -> Result<PackView, String> {
    let builder = state.inner().clone();
    blocking(move || {
        let _gate = builder.idle()?;
        let r = Recipe::load(&path)?;
        r.validate()?;
        let mut s = Settings::load_checked()?;
        s.remember(&path);
        s.save()?;
        pack_view(&s, &path)
    })
    .await
}

#[tauri::command]
pub async fn open_recipe(app: AppHandle, state: State<'_, Builder>) -> Result<Option<PackView>, String> {
    use tauri_plugin_dialog::DialogExt;
    let builder = state.inner().clone();
    blocking(move || {
        let _gate = builder.idle()?;
        let picked =
            app.dialog().file().add_filter("Pip recipe", &["toml"]).set_title("Open a recipe").blocking_pick_file();
        let Some(file) = picked else { return Ok(None) };
        let path = file.into_path().map_err(|e| anyhow!("{e}"))?;
        let r = Recipe::load(&path)?;
        r.validate()?;
        let mut s = Settings::load_checked()?;
        s.remember(&path);
        s.save()?;
        pack_view(&s, &path).map(Some)
    })
    .await
}

/// Make an empty recipe in Pip's packs folder and open it.
#[tauri::command]
pub async fn new_pack(state: State<'_, Builder>, starter: Option<bool>) -> Result<PackView, String> {
    let builder = state.inner().clone();
    blocking(move || {
        let _gate = builder.idle()?;
        let path = create_pack(&config::config_dir()?.join("packs"), starter.unwrap_or(false))?;
        let mut s = Settings::load_checked()?;
        s.remember(&path);
        s.save()?;
        pack_view(&s, &path)
    })
    .await
}

/// Write a new recipe into `dir` under the first free name: an empty pack, or
/// the bundled VNV Utilities recipe (the one tested end to end) as a start.
fn create_pack(dir: &Path, starter: bool) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let base = if starter { "VNV Utilities" } else { "New pack" };
    for n in 1..1000 {
        let name = if n == 1 { base.to_string() } else { format!("{base} {n}") };
        let path = dir.join(format!("{name}.toml"));
        let text = if starter {
            crate::builder::EXAMPLE.replacen("name = \"VNV Utilities\"", &format!("name = \"{name}\""), 1)
        } else {
            format!("[pack]\nname = \"{name}\"\n")
        };
        // create_new: never overwrite a pack, even one made since the check.
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                use std::io::Write;
                f.write_all(text.as_bytes())?;
                f.sync_all()?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    bail!("too many packs named {base} in {}", dir.display())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupInfo {
    setup: Option<SetupView>,
    /// Global MO2 instances: (name, folder).
    instances: Vec<(String, PathBuf)>,
    error: Option<String>,
}

#[tauri::command]
pub async fn setup() -> Result<SetupInfo, String> {
    blocking(|| {
        let s = Settings::load();
        let instances = Instance::list_global();
        let r = s.instance().and_then(|i| view::setup(&i, s.profile.as_deref()));
        Ok(match r {
            Ok(v) => SetupInfo { setup: Some(v), instances, error: None },
            Err(e) => SetupInfo { setup: None, instances, error: Some(format!("{e:#}")) },
        })
    })
    .await
}

#[tauri::command]
pub async fn choose_instance(state: State<'_, Builder>, instance: String) -> Result<SetupInfo, String> {
    let builder = state.inner().clone();
    blocking(move || {
        let _gate = builder.idle()?;
        let i = Instance::find(Some(&instance))?;
        if !i.is_new_vegas() {
            bail!("{instance} is not a New Vegas instance");
        }
        let mut s = Settings::load_checked()?;
        s.instance = Some(instance);
        s.profile = None;
        s.save()
    })
    .await?;
    setup().await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NexusInfo {
    connected: bool,
    /// Where the login comes from: "MO2", "file", "env".
    via: Option<String>,
    name: Option<String>,
    premium: bool,
    error: Option<String>,
}

#[tauri::command]
pub async fn nexus() -> Result<NexusInfo, String> {
    blocking(|| {
        let none = |e: String| NexusInfo { connected: false, via: None, name: None, premium: false, error: Some(e) };
        let (key, source) = match config::load_key() {
            Ok(k) => k,
            Err(e) => return Ok(none(format!("{e:#}"))),
        };
        let via = match source {
            config::KeySource::Mo2 => "MO2",
            config::KeySource::File(_) => "file",
            config::KeySource::Env => "env",
        };
        Ok(match Nexus::new(key).validate() {
            Ok(u) => NexusInfo {
                connected: true,
                via: Some(via.into()),
                name: Some(u.name),
                premium: u.is_premium,
                error: None,
            },
            Err(e) => NexusInfo { via: Some(via.into()), ..none(format!("{e:#}")) },
        })
    })
    .await
}

#[tauri::command]
pub async fn plugins() -> Result<PluginsView, String> {
    blocking(|| {
        let s = Settings::load();
        view::plugins(&s.instance()?, s.profile.as_deref())
    })
    .await
}

/// Write the load order again. Installs nothing and switches no mods.
#[tauri::command]
pub async fn fix_load_order(state: State<'_, Builder>) -> Result<PluginsView, String> {
    let builder = state.inner().clone();
    blocking(move || {
        let _gate = builder.idle()?;
        let s = Settings::load();
        let inst = s.instance()?;
        apply::fix_order(&inst, &Options { profile: s.profile.clone(), ..Default::default() })?;
        view::plugins(&inst, s.profile.as_deref())
    })
    .await
}

#[tauri::command]
pub async fn set_enabled(state: State<'_, Builder>, name: String, enabled: bool) -> Result<PackView, String> {
    let builder = state.inner().clone();
    blocking(move || {
        let _gate = builder.idle()?;
        let s = Settings::load();
        let path = s.current()?;
        recipe::set_enabled(&path, &name, enabled)?;
        pack_view(&s, &path)
    })
    .await
}

#[tauri::command]
pub async fn mark_step(state: State<'_, Builder>, name: String, done: bool) -> Result<PackView, String> {
    let builder = state.inner().clone();
    blocking(move || {
        let _gate = builder.idle()?;
        let s = Settings::load();
        apply::mark_step(&s.instance()?, &name, done)?;
        pack_view(&s, &s.current()?)
    })
    .await
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    /// "plan", "download" or "install".
    phase: &'static str,
    current: String,
    done: u64,
    total: u64,
}

/// Nexus with download progress sent to the window.
struct Reporting<'a> {
    nexus: Nexus,
    app: &'a AppHandle,
    total: u64,
    /// Bytes of files finished in this run.
    finished: Cell<u64>,
    last: Cell<Instant>,
    current: std::cell::RefCell<String>,
}

impl Reporting<'_> {
    fn emit(&self, phase: &'static str, extra: u64, force: bool) {
        if !force && self.last.get().elapsed() < Duration::from_millis(120) {
            return;
        }
        self.last.set(Instant::now());
        let p = Progress {
            phase,
            current: self.current.borrow().clone(),
            done: (self.finished.get() + extra).min(self.total),
            total: self.total,
        };
        let _ = self.app.emit("install-progress", p);
    }
    fn download(&self, url: &str, dest: &Path, expected: Option<u64>) -> Result<u64> {
        let agent = pip_core::nexus::plain_agent();
        let n = pip_core::nexus::download(&agent, url, dest, expected, &mut |got| self.emit("download", got, false))?;
        self.finished.set(self.finished.get() + expected.unwrap_or(n));
        self.emit("download", 0, true);
        Ok(n)
    }
}

impl Remote for Reporting<'_> {
    fn mod_info(&self, mod_id: u64) -> Result<ModInfo> {
        self.nexus.mod_info(mod_id)
    }
    fn mod_files(&self, mod_id: u64) -> Result<Vec<NexusFile>> {
        self.nexus.mod_files(mod_id)
    }
    fn fetch_nexus(&self, mod_id: u64, file_id: u64, dest: &Path, expected: Option<u64>) -> Result<u64> {
        let url = self.nexus.download_url(mod_id, file_id)?;
        self.download(&url, dest, expected)
    }
    fn fetch_url(&self, url: &str, dest: &Path, expected: Option<u64>) -> Result<u64> {
        self.download(url, dest, expected)
    }
}

#[derive(Serialize)]
pub struct InstallResult {
    report: Report,
    pack: PackView,
}

fn load_fresh_lock(recipe_path: &Path) -> Option<Lock> {
    let lp = lock::lock_path(recipe_path);
    if !lp.is_file() {
        return None;
    }
    let lock = Lock::load(&lp).ok()?;
    lock.is_stale(recipe_path).ok().is_some_and(|stale| !stale).then_some(lock)
}

fn ensure_instance_clean(inst: &Instance) -> Result<apply::State> {
    apply::State::load(inst)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectedRecovery {
    #[serde(flatten)]
    pending: apply::PendingRecovery,
    identity: String,
}

fn recovery_identity(inst: &Instance) -> Result<String> {
    use sha2::{Digest, Sha256};
    let journal = inst.pip_dir().join("pending-mod-install.json");
    let bytes = std::fs::read(&journal).with_context(|| format!("reading {}", journal.display()))?;
    let mut hash = Sha256::new();
    hash.update(serde_json::to_vec(inst)?);
    hash.update(bytes);
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn inspect_recovery_for(inst: &Instance) -> Result<Option<InspectedRecovery>> {
    let path = inst.pip_dir().join("pending-mod-install.json");
    if !path.try_exists()? {
        return Ok(None);
    }
    let before = recovery_identity(inst)?;
    let pending = apply::inspect_pending_install(inst)?
        .ok_or_else(|| anyhow!("recovery journal disappeared during inspection"))?;
    let after = recovery_identity(inst)?;
    if before != after {
        bail!("recovery journal changed during inspection; review it again");
    }
    Ok(Some(InspectedRecovery { pending, identity: after }))
}

fn recover_pending_for(inst: &Instance, confirm: bool, identity: &str) -> Result<apply::RecoveryReport> {
    if !confirm {
        bail!("explicit user confirmation is required before recovering an interrupted installation");
    }
    if !cfg!(test)
        && let Some(why) = mo2::check_busy()?
    {
        bail!("{why}.");
    }
    apply::recover_game_root_journal_checked(inst, identity)
}

/// Inspect any interrupted installation journal without changing anything on disk.
#[tauri::command]
pub async fn pending_recovery() -> Result<Option<InspectedRecovery>, String> {
    blocking(|| {
        let s = Settings::load();
        let Ok(inst) = s.instance() else {
            return Ok(None);
        };
        inspect_recovery_for(&inst)
    })
    .await
}

/// Explicitly recover an interrupted game-root installation after user confirmation.
#[tauri::command]
pub async fn recover_pending(
    state: State<'_, Builder>,
    confirm: bool,
    identity: String,
) -> Result<apply::RecoveryReport, String> {
    let builder = state.inner().clone();
    blocking(move || {
        let _gate = builder.idle()?;
        let s = Settings::load();
        let inst = s.instance()?;
        recover_pending_for(&inst, confirm, &identity)
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplacementApproval {
    recipe_path: PathBuf,
    instance_path: PathBuf,
}

fn replacement_allowed(approval: Option<&ReplacementApproval>, recipe: &Path, inst: &Instance) -> Result<bool> {
    let Some(approval) = approval else { return Ok(false) };
    if approval.recipe_path != recipe || Some(approval.instance_path.as_path()) != inst.ini_path.parent() {
        bail!("pack or instance changed since replacement was approved; start again");
    }
    Ok(true)
}

fn resolve_install_lock<F, G>(recipe_path: &Path, mut on_plan: F, make_remote: G) -> Result<Lock>
where
    F: FnMut(),
    G: FnOnce() -> Result<Box<dyn Remote>>,
{
    if let Some(l) = load_fresh_lock(recipe_path) {
        return Ok(l);
    }
    Recipe::load(recipe_path)?.validate()?;
    let lp = lock::lock_path(recipe_path);
    let needs_plan_nexus = lock::needs_nexus_plan(recipe_path, true)?;
    let (l, _) = if needs_plan_nexus {
        on_plan();
        let remote = make_remote()?;
        lock::plan_reusing_lock(recipe_path, remote.as_ref()).context("planning the pack against Nexus")?
    } else {
        lock::plan_reusing_lock(recipe_path, &Nexus::new("")).context("planning the pack")?
    };
    l.save(&lp)?;
    Ok(l)
}

/// Plan (when the recipe changed since its lock), then download and install.
#[tauri::command]
pub async fn install(
    app: AppHandle,
    state: State<'_, Builder>,
    approval: Option<ReplacementApproval>,
) -> Result<InstallResult, String> {
    let builder = state.inner().clone();
    blocking(move || {
        let _gate = builder.idle()?;
        let s = Settings::load();
        let path = s.current()?;
        let inst = s.instance()?;
        // Fail closed on an interrupted mod swap before talking to Nexus or rewriting the lock.
        let replace_foreign = replacement_allowed(approval.as_ref(), &path, &inst)?;
        let state = ensure_instance_clean(&inst)?;
        // `apply` refuses too; asking first saves planning against Nexus.
        if let Some(why) = mo2::check_busy()? {
            bail!("{why}.");
        }
        let lock = resolve_install_lock(
            &path,
            || {
                let _ =
                    app.emit("install-progress", Progress { phase: "plan", current: String::new(), done: 0, total: 0 });
            },
            || Ok(Box::new(Nexus::from_config()?)),
        )?;
        let needs_fetch_nexus = apply::needs_nexus_fetch(&lock, &state, &inst, s.profile.as_deref(), false);
        let nexus = if needs_fetch_nexus { Nexus::from_config()? } else { Nexus::new("") };
        let total: u64 = lock
            .mods
            .iter()
            .filter(|m| m.enabled && m.target != Target::Manual)
            .flat_map(|m| m.files.iter().map(move |f| (m, f)))
            .filter(|(m, f)| f.local.is_none() && !apply::archive_cached(m, f, &inst))
            .filter_map(|(_, f)| f.size)
            .sum();
        let remote = Reporting {
            nexus,
            app: &app,
            total,
            finished: Cell::new(0),
            last: Cell::new(Instant::now()),
            current: Default::default(),
        };
        let opts = Options { profile: s.profile.clone(), replace_foreign, ..Default::default() };
        let report = apply::apply(&lock, &inst, &remote, &opts, &|msg| {
            if let Some(name) = msg.strip_prefix("installing ") {
                *remote.current.borrow_mut() = name.to_string();
                remote.emit("install", 0, true);
            }
        })?;
        Ok(InstallResult { report, pack: pack_view(&s, &path)? })
    })
    .await
}

/// Start New Vegas through MO2: the patched FalloutNV.exe loads xNVSE by
/// itself; before the 4GB patch, nvse_loader.exe does.
#[tauri::command]
pub async fn play(state: State<'_, Builder>) -> Result<(), String> {
    let builder = state.inner().clone();
    blocking(move || {
        let _gate = builder.exclusive()?;
        if let Some(why) = mo2::check_busy()? {
            bail!("{why}.");
        }
        let s = Settings::load();
        let inst = s.instance()?;
        ensure_instance_clean(&inst)?;
        let setup = view::setup(&inst, s.profile.as_deref())?;
        let exe = setup.mo2.exe.ok_or_else(|| anyhow!("could not find ModOrganizer.exe for this instance"))?;
        let game = inst.game_path.clone().ok_or_else(|| anyhow!("the instance has no game folder"))?;
        let loader = pip_core::paths::child_ci(&game, "nvse_loader.exe");
        let target = match (setup.game.patched_4gb, loader) {
            (Some(false), Some(l)) => l,
            _ => pip_core::paths::child_ci(&game, "FalloutNV.exe")
                .ok_or_else(|| anyhow!("FalloutNV.exe is not in {}", game.display()))?,
        };
        let mut cmd = std::process::Command::new(&exe);
        let global = std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("ModOrganizer"));
        let is_global = match (inst.ini_path.parent().and_then(Path::parent), global.as_deref()) {
            (Some(parent), Some(g)) => {
                parent == g || (cfg!(windows) && parent.to_string_lossy().eq_ignore_ascii_case(&g.to_string_lossy()))
            }
            _ => false,
        };
        if is_global {
            cmd.args(["-i", &setup.mo2.instance]);
        }
        cmd.arg("run").arg(&target);
        cmd.spawn().with_context(|| format!("starting {}", exe.display()))?;
        Ok(())
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FolderKind {
    Downloads,
    Mods,
    Pack,
}

#[tauri::command]
pub async fn open_folder(app: AppHandle, which: FolderKind) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    blocking(move || {
        let s = Settings::load();
        let path = match which {
            FolderKind::Downloads => s.instance()?.downloads_dir,
            FolderKind::Mods => s.instance()?.mods_dir,
            FolderKind::Pack => s
                .current
                .as_ref()
                .and_then(|p| p.parent().map(Path::to_path_buf))
                .ok_or_else(|| anyhow!("no pack is open"))?,
        };
        if !path.is_dir() {
            bail!("folder {} does not exist yet", path.display());
        }
        app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(|e| anyhow!("{e}"))
    })
    .await
}

/// Folders the window may want to open.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Folders {
    downloads: Option<PathBuf>,
    mods: Option<PathBuf>,
    pack: Option<PathBuf>,
}

#[tauri::command]
pub async fn folders() -> Result<Folders, String> {
    blocking(|| {
        let s = Settings::load();
        let i = s.instance().ok();
        Ok(Folders {
            downloads: i.as_ref().map(|i| i.downloads_dir.clone()),
            mods: i.as_ref().map(|i| i.mods_dir.clone()),
            pack: s.current.as_ref().and_then(|p| p.parent().map(Path::to_path_buf)),
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_packs_never_overwrite_and_the_starter_is_a_valid_recipe() {
        let dir = tempfile::tempdir().unwrap();
        let a = create_pack(dir.path(), false).unwrap();
        let b = create_pack(dir.path(), false).unwrap();
        assert_eq!(a.file_name().unwrap(), "New pack.toml");
        assert_eq!(b.file_name().unwrap(), "New pack 2.toml");
        let s1 = create_pack(dir.path(), true).unwrap();
        let s2 = create_pack(dir.path(), true).unwrap();
        assert_eq!(s2.file_name().unwrap(), "VNV Utilities 2.toml");
        for p in [&a, &s1, &s2] {
            let r = pip_core::recipe::Recipe::parse(&std::fs::read_to_string(p).unwrap()).unwrap();
            r.validate().unwrap();
        }
        let r2 = pip_core::recipe::Recipe::parse(&std::fs::read_to_string(&s2).unwrap()).unwrap();
        assert_eq!(r2.pack.name, "VNV Utilities 2");
        assert!(r2.mods.len() > 10);
    }

    #[test]
    fn replacement_approval_is_bound_to_pack_and_instance() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("MO2");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ModOrganizer.ini"), "[General]\ngameName=New Vegas\n").unwrap();
        let inst = Instance::open(&dir).unwrap();
        let recipe = t.path().join("pack.toml");
        let approval = ReplacementApproval { recipe_path: recipe.clone(), instance_path: dir.clone() };
        assert!(!replacement_allowed(None, &recipe, &inst).unwrap());
        assert!(replacement_allowed(Some(&approval), &recipe, &inst).unwrap());
        assert!(replacement_allowed(Some(&approval), &t.path().join("other.toml"), &inst).is_err());
        let other = ReplacementApproval { recipe_path: recipe.clone(), instance_path: t.path().join("other") };
        assert!(replacement_allowed(Some(&other), &recipe, &inst).is_err());
    }

    #[test]
    fn packs_from_refuses_interrupted_swap_journal() {
        let t = tempfile::tempdir().unwrap();
        let inst_dir = t.path().join("MO2");
        std::fs::create_dir_all(inst_dir.join("pip")).unwrap();
        std::fs::write(inst_dir.join("ModOrganizer.ini"), "[General]\ngameName=New Vegas\n").unwrap();
        std::fs::write(inst_dir.join("pip/pending-mod-install.json"), "{}").unwrap();
        let recipe = t.path().join("pack.toml");
        std::fs::write(&recipe, "[pack]\nname = \"Pack\"\n").unwrap();
        let settings = Settings {
            packs: vec![recipe.clone()],
            current: Some(recipe),
            instance: Some(inst_dir.to_string_lossy().into_owned()),
            profile: None,
        };
        let err = format!("{:#}", packs_from(&settings).unwrap_err());
        assert!(err.contains("interrupted mod installation"), "{err}");
    }

    #[test]
    fn corrupt_lock_is_treated_as_stale_instead_of_breaking_install() {
        let t = tempfile::tempdir().unwrap();
        let recipe = t.path().join("pack.toml");
        std::fs::write(&recipe, "[pack]\nname = \"Pack\"\n").unwrap();
        let lp = lock::lock_path(&recipe);
        std::fs::write(&lp, "{truncated json").unwrap();
        assert!(load_fresh_lock(&recipe).is_none());

        std::fs::write(&lp, r#"{"format":99,"pack":"Pack","recipe_hash":"","created":"0","mods":[]}"#).unwrap();
        assert!(load_fresh_lock(&recipe).is_none());
    }

    #[test]
    fn install_and_play_preflight_refuse_interrupted_swap_journal() {
        let t = tempfile::tempdir().unwrap();
        let inst_dir = t.path().join("MO2");
        std::fs::create_dir_all(inst_dir.join("pip")).unwrap();
        std::fs::write(inst_dir.join("ModOrganizer.ini"), "[General]\ngameName=New Vegas\n").unwrap();
        std::fs::write(inst_dir.join("pip/pending-mod-install.json"), "{}").unwrap();
        let inst = Instance::open(&inst_dir).unwrap();
        let err = format!("{:#}", ensure_instance_clean(&inst).unwrap_err());
        assert!(err.contains("interrupted mod installation"), "{err}");
    }

    #[test]
    fn inspected_recovery_includes_identity_bound_to_journal_and_instance() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("MO2");
        std::fs::create_dir_all(dir.join("pip")).unwrap();
        std::fs::write(dir.join("ModOrganizer.ini"), "[General]\ngameName=New Vegas\n").unwrap();
        std::fs::write(dir.join("pip/pending-mod-install.json"), "{}").unwrap();
        let inst = Instance::open(&dir).unwrap();
        let pending = inspect_recovery_for(&inst).unwrap().unwrap();
        let value = serde_json::to_value(pending).unwrap();
        assert!(value.get("identity").is_some(), "inspection must provide an identity to confirm");
    }

    #[test]
    fn recovery_rejects_changed_journal_or_instance_before_mutation() {
        let t = tempfile::tempdir().unwrap();
        let make = |name: &str| {
            let dir = t.path().join(name);
            std::fs::create_dir_all(dir.join("pip")).unwrap();
            std::fs::write(dir.join("ModOrganizer.ini"), "[General]\ngameName=New Vegas\n").unwrap();
            std::fs::write(dir.join("pip/pending-mod-install.json"), "{}").unwrap();
            Instance::open(&dir).unwrap()
        };
        let a = make("A");
        let b = make("B");
        let identity = recovery_identity(&a).unwrap();
        let err = format!("{:#}", recover_pending_for(&b, true, &identity).unwrap_err());
        assert!(err.contains("changed"), "{err}");
        std::fs::write(a.pip_dir().join("pending-mod-install.json"), "{ }").unwrap();
        let err = format!("{:#}", recover_pending_for(&a, true, &identity).unwrap_err());
        assert!(err.contains("changed"), "{err}");
        assert_eq!(std::fs::read_to_string(a.pip_dir().join("pending-mod-install.json")).unwrap(), "{ }");
        assert_eq!(std::fs::read_to_string(b.pip_dir().join("pending-mod-install.json")).unwrap(), "{}");
    }

    #[test]
    fn recover_pending_requires_explicit_confirmation() {
        let t = tempfile::tempdir().unwrap();
        let inst_dir = t.path().join("MO2");
        let game_dir = t.path().join("Game");
        std::fs::create_dir_all(inst_dir.join("pip")).unwrap();
        std::fs::create_dir_all(&game_dir).unwrap();
        std::fs::write(
            inst_dir.join("ModOrganizer.ini"),
            format!("[General]\ngameName=New Vegas\ngamePath={}\n", game_dir.to_string_lossy().replace('\\', "/")),
        )
        .unwrap();
        std::fs::write(inst_dir.join("pip/pending-mod-install.json"), "{}").unwrap();
        let inst = Instance::open(&inst_dir).unwrap();
        let err = format!("{:#}", recover_pending_for(&inst, false, "").unwrap_err());
        assert!(err.contains("explicit user confirmation"), "{err}");
        assert!(inst_dir.join("pip/pending-mod-install.json").exists());
    }

    struct StubRemote {
        calls: std::sync::Arc<std::sync::Mutex<Vec<u64>>>,
    }

    impl Remote for StubRemote {
        fn mod_info(&self, mod_id: u64) -> Result<ModInfo> {
            self.calls.lock().unwrap().push(mod_id);
            Ok(serde_json::from_value(serde_json::json!({
                "mod_id": mod_id, "name": format!("Mod {mod_id}"), "version": "1.0", "available": true
            }))?)
        }
        fn mod_files(&self, mod_id: u64) -> Result<Vec<NexusFile>> {
            Ok(vec![NexusFile {
                file_id: mod_id * 10,
                name: format!("Mod {mod_id}"),
                version: Some("1.0".into()),
                category_name: Some("MAIN".into()),
                category_id: Some(1),
                is_primary: true,
                size_in_bytes: Some(1024),
                size_kb: None,
                file_name: format!("mod-{mod_id}.7z"),
                uploaded_timestamp: 0,
                description: None,
            }])
        }
        fn fetch_nexus(&self, _mod_id: u64, _file_id: u64, _dest: &Path, _expected: Option<u64>) -> Result<u64> {
            bail!("not used")
        }
        fn fetch_url(&self, _url: &str, _dest: &Path, _expected: Option<u64>) -> Result<u64> {
            bail!("not used")
        }
    }

    #[test]
    fn resolve_install_lock_skips_nexus_on_toggles_and_queries_only_new_mods() {
        let t = tempfile::tempdir().unwrap();
        let recipe = t.path().join("pack.toml");
        std::fs::write(
            &recipe,
            "[pack]\nname = \"P\"\n\n[[mod]]\nname = \"One\"\nnexus = 1\n\n[[mod]]\nname = \"Two\"\nnexus = 2\n",
        )
        .unwrap();

        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut plan_events = 0;
        let mut remote_builds = 0;
        let lock1 = resolve_install_lock(
            &recipe,
            || plan_events += 1,
            || {
                remote_builds += 1;
                Ok(Box::new(StubRemote { calls: calls.clone() }))
            },
        )
        .unwrap();
        assert_eq!(plan_events, 1);
        assert_eq!(remote_builds, 1);
        assert_eq!(*calls.lock().unwrap(), vec![1, 2]);
        assert_eq!(lock1.mods.len(), 2);

        // Toggle off: neither on_plan nor make_remote should run.
        recipe::set_enabled(&recipe, "One", false).unwrap();
        calls.lock().unwrap().clear();
        let mut plan_events = 0;
        let mut remote_builds = 0;
        let lock2 = resolve_install_lock(
            &recipe,
            || plan_events += 1,
            || {
                remote_builds += 1;
                Ok(Box::new(StubRemote { calls: calls.clone() }))
            },
        )
        .unwrap();
        assert_eq!(plan_events, 0);
        assert_eq!(remote_builds, 0);
        assert!(calls.lock().unwrap().is_empty());
        assert!(!lock2.mods[0].enabled);

        // Toggle back on: still zero Nexus calls.
        recipe::set_enabled(&recipe, "One", true).unwrap();
        let mut plan_events = 0;
        let mut remote_builds = 0;
        let lock3 = resolve_install_lock(
            &recipe,
            || plan_events += 1,
            || {
                remote_builds += 1;
                Ok(Box::new(StubRemote { calls: calls.clone() }))
            },
        )
        .unwrap();
        assert_eq!(plan_events, 0);
        assert_eq!(remote_builds, 0);
        assert!(calls.lock().unwrap().is_empty());
        assert!(lock3.mods[0].enabled);
        assert_eq!(lock3.mods[0].files, lock1.mods[0].files);

        // Adding a third Nexus mod only queries mod 3.
        std::fs::write(
            &recipe,
            "[pack]\nname = \"P\"\n\n[[mod]]\nname = \"One\"\nnexus = 1\n\n[[mod]]\nname = \"Two\"\nnexus = 2\n\n[[mod]]\nname = \"Three\"\nnexus = 3\n",
        )
        .unwrap();
        let mut plan_events = 0;
        let mut remote_builds = 0;
        let lock4 = resolve_install_lock(
            &recipe,
            || plan_events += 1,
            || {
                remote_builds += 1;
                Ok(Box::new(StubRemote { calls: calls.clone() }))
            },
        )
        .unwrap();
        assert_eq!(plan_events, 1);
        assert_eq!(remote_builds, 1);
        assert_eq!(*calls.lock().unwrap(), vec![3]);
        assert_eq!(lock4.mods.len(), 3);
    }
}
