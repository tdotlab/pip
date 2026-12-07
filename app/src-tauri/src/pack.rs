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
pub async fn new_pack(state: State<'_, Builder>) -> Result<PackView, String> {
    let builder = state.inner().clone();
    blocking(move || {
        let _gate = builder.idle()?;
        let dir = config::config_dir()?.join("packs");
        std::fs::create_dir_all(&dir)?;
        let (name, path) = (1..)
            .map(|n| if n == 1 { "New pack".to_string() } else { format!("New pack {n}") })
            .map(|n| {
                let p = dir.join(format!("{n}.toml"));
                (n, p)
            })
            .find(|(_, p)| !p.exists())
            .unwrap();
        std::fs::write(&path, format!("[pack]\nname = \"{name}\"\n"))?;
        let mut s = Settings::load_checked()?;
        s.remember(&path);
        s.save()?;
        pack_view(&s, &path)
    })
    .await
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

/// Plan (when the recipe changed since its lock), then download and install.
#[tauri::command]
pub async fn install(app: AppHandle, state: State<'_, Builder>) -> Result<InstallResult, String> {
    let builder = state.inner().clone();
    blocking(move || {
        let _gate = builder.idle()?;
        let s = Settings::load();
        let path = s.current()?;
        let inst = s.instance()?;
        // `apply` refuses too; asking first saves planning against Nexus.
        if let Some(why) = mo2::check_busy()? {
            bail!("{why}.");
        }
        let lp = lock::lock_path(&path);
        let fresh = lp.is_file() && !Lock::load(&lp)?.is_stale(&path)?;
        let parsed = Recipe::load(&path)?;
        let lock = if fresh {
            Lock::load(&lp)?
        } else {
            let _ = app.emit("install-progress", Progress { phase: "plan", current: String::new(), done: 0, total: 0 });
            let needs_plan_nexus = parsed.mods.iter().any(|m| m.nexus.is_some());
            let (l, _) = if needs_plan_nexus {
                let nexus = Nexus::from_config()?;
                lock::plan(&path, &nexus).context("planning the pack against Nexus")?
            } else {
                lock::plan(&path, &Nexus::new("")).context("planning the pack")?
            };
            l.save(&lp)?;
            l
        };
        let state = apply::State::load(&inst).unwrap_or_default();
        let needs_fetch_nexus = lock.mods.iter().any(|m| {
            if !m.enabled || m.target == Target::Manual {
                return false;
            }
            let fp = m.fingerprint();
            let up_to_date = state.mods.get(&m.name.to_lowercase()).is_some_and(|r| r.fingerprint == fp)
                && (m.target == Target::GameRoot || inst.mods_dir.join(&m.name).is_dir());
            if up_to_date {
                return false;
            }
            m.files.iter().any(|f| f.file_id.is_some() && !apply::archive_cached(m, f, &inst))
        });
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
        let opts = Options { profile: s.profile.clone(), ..Default::default() };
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
}
