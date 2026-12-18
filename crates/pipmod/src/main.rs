//! `pipmod`: Pip's command line. Every command prints plain text, or JSON
//! with `--json` (for agents). Nothing here makes decisions; it calls
//! pip-core and reports.

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use pip_core::apply::{self, Options};
use pip_core::lock::{self, Lock};
use pip_core::mo2::{self, Instance};
use pip_core::nexus::Nexus;
use pip_core::recipe::Recipe;
use pip_core::{config, fomod, layout};
use std::collections::BTreeMap;
use std::io::BufRead;
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(name = "pipmod", version, about = "Pip: build Fallout: New Vegas modlists into Mod Organizer 2")]
struct Cli {
    /// Machine-readable output.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Nexus API key.
    Auth {
        #[command(subcommand)]
        cmd: AuthCmd,
    },
    /// Search New Vegas mods on Nexus by name.
    Search {
        terms: Vec<String>,
        #[arg(long, default_value_t = 10)]
        count: u32,
    },
    /// Show a Nexus mod and its files (to verify an ID before using it).
    Mod {
        id: u64,
        /// Include old and archived files.
        #[arg(long)]
        all: bool,
    },
    /// Show the MO2 instance Pip would use.
    Instance {
        #[arg(long, env = "PIP_MO2_INSTANCE")]
        instance: Option<String>,
        /// List global instances instead.
        #[arg(long)]
        list: bool,
    },
    /// Recipe tools.
    Recipe {
        #[command(subcommand)]
        cmd: RecipeCmd,
    },
    /// Resolve a recipe against Nexus and write <recipe>.lock.json.
    Plan { recipe: PathBuf },
    /// Install a planned recipe into MO2.
    Apply {
        /// The recipe (its lock is used) or a lock file.
        path: PathBuf,
        #[arg(long, env = "PIP_MO2_INSTANCE")]
        instance: Option<String>,
        #[arg(long)]
        profile: Option<String>,
        /// Show what would happen; change nothing.
        #[arg(long)]
        dry_run: bool,
        /// Run while MO2 is open, and replace mod folders Pip did not make
        /// (the old ones go to the backup).
        #[arg(long)]
        force: bool,
        /// Proceed even while MO2 or New Vegas is running.
        #[arg(long)]
        ignore_running: bool,
        /// Replace existing mod folders Pip did not create.
        #[arg(long)]
        replace_foreign: bool,
    },
    /// Show the FOMOD installer inside an archive: steps, groups, options.
    Fomod {
        archive: PathBuf,
        #[arg(long)]
        subdir: Option<String>,
    },
    /// Install one local archive as a mod (for manual downloads).
    Install {
        archive: PathBuf,
        #[arg(long)]
        name: String,
        /// FOMOD choice, "Group=Option" or "Step/Group=Option"; repeatable.
        #[arg(long = "choice")]
        choices: Vec<String>,
        #[arg(long)]
        subdir: Option<String>,
        #[arg(long, env = "PIP_MO2_INSTANCE")]
        instance: Option<String>,
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        ignore_running: bool,
        #[arg(long)]
        replace_foreign: bool,
    },
    /// Check an instance: plugin masters, load order, xNVSE.
    Check {
        #[arg(long, env = "PIP_MO2_INSTANCE")]
        instance: Option<String>,
        #[arg(long)]
        profile: Option<String>,
    },
    /// Write the load order again: masters first, official DLC ticked, plugin
    /// files dated to match. Installs nothing and switches no mods.
    Sort {
        #[arg(long, env = "PIP_MO2_INSTANCE")]
        instance: Option<String>,
        #[arg(long)]
        profile: Option<String>,
        /// Run while MO2 or the game is open.
        #[arg(long)]
        force: bool,
        /// Proceed even while MO2 or New Vegas is running.
        #[arg(long)]
        ignore_running: bool,
    },
    /// Inspect or explicitly recover an interrupted game-root installation.
    Recover {
        #[arg(long, env = "PIP_MO2_INSTANCE")]
        instance: Option<String>,
        /// Confirm and perform the recovery (without --confirm, only inspects and changes nothing).
        #[arg(long)]
        confirm: bool,
    },
}

#[derive(Subcommand)]
enum AuthCmd {
    /// Which key is in use, and whether Nexus accepts it.
    Status,
    /// Save a key. Reads it from stdin when not given, so it stays out of
    /// shell history.
    Set { key: Option<String> },
}

#[derive(Subcommand)]
enum RecipeCmd {
    /// Validate a recipe offline.
    Check { recipe: PathBuf },
}

fn out(json: bool, value: &impl serde::Serialize, text: impl FnOnce() -> String) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(value)?);
    } else {
        print!("{}", text());
    }
    Ok(())
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

fn load_lock(path: &Path) -> Result<Lock> {
    let is_lock = path.to_string_lossy().to_ascii_lowercase().ends_with(".json");
    if is_lock {
        return Lock::load(path);
    }
    let lp = lock::lock_path(path);
    if !lp.is_file() {
        bail!("no lock for {}; run `pipmod plan {}` first", path.display(), path.display());
    }
    let l = Lock::load(&lp)?;
    if l.is_stale(path)? {
        bail!("{} changed since it was planned; run `pipmod plan {}` again", path.display(), path.display());
    }
    Ok(l)
}

fn print_report(r: &apply::Report) -> String {
    let mut s = String::new();
    let head = if r.dry_run { "Would install" } else { "Installed" };
    if !r.installed.is_empty() {
        s += &format!("{head} ({}):\n", r.installed.len());
        for m in &r.installed {
            s += &format!("  {m}\n");
        }
    }
    if !r.up_to_date.is_empty() {
        s += &format!("Already up to date: {}\n", r.up_to_date.join(", "));
    }
    if !r.downloaded.is_empty() {
        s += &format!("Downloaded {} archive(s).\n", r.downloaded.len());
    }
    for f in &r.fomod {
        s += &format!("FOMOD choices for {}:\n", f.name);
        for c in &f.choices {
            s += &format!(
                "  {}/{}: {}{}\n",
                c.step,
                c.group,
                if c.selected.is_empty() { "(nothing)".into() } else { c.selected.join(", ") },
                if c.defaulted { "  [installer default]" } else { "" }
            );
        }
    }
    if !r.manual.is_empty() {
        s += "Do these by hand:\n";
        for m in &r.manual {
            s += &format!("  {}: {}", m.name, m.steps.trim());
            if let Some(l) = &m.link {
                s += &format!(" ({l})");
            }
            s += "\n";
        }
    }
    for n in &r.notes {
        s += &format!("note: {n}\n");
    }
    if let Some(c) = &r.check {
        s += &check_text(c);
    }
    if let Some(b) = &r.backup {
        s += &format!("Profile backup: {}\n", b.display());
    }
    s
}

fn check_text(c: &pip_core::plugins::CheckReport) -> String {
    let mut s = format!("Active plugins: {}\n", c.active_count);
    for (p, m) in &c.missing_masters {
        s += &format!("  MISSING MASTER: {p} needs {m}, which is not in game Data or any enabled mod\n");
    }
    for (p, m) in &c.inactive_masters {
        s += &format!("  INACTIVE MASTER: {p} needs {m}, which is installed but not ticked\n");
    }
    for (p, m) in &c.misordered {
        s += &format!("  ORDER: {p} loads before its master {m}\n");
    }
    for (p, m) in &c.master_after_plugin {
        s += &format!("  ORDER: {m} is a master file and must load before {p}\n");
    }
    for (p, why) in &c.unreadable {
        s += &format!("  UNREADABLE: {p}: {why}\n");
    }
    for w in &c.warnings {
        s += &format!("  warning: {w}\n");
    }
    if c.is_clean() {
        s += "  Plugins look consistent.\n";
    }
    s
}

fn parse_choices(raw: &[String]) -> Result<BTreeMap<String, Vec<String>>> {
    let mut m: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for c in raw {
        let (k, v) = c.split_once('=').with_context(|| format!("--choice \"{c}\" needs Group=Option"))?;
        m.entry(k.trim().to_string()).or_default().push(v.trim().to_string());
    }
    Ok(m)
}

fn run(cli: Cli) -> Result<i32> {
    let json = cli.json;
    match cli.cmd {
        Cmd::Auth { cmd: AuthCmd::Status } => {
            let (key, source) = config::load_key()?;
            let n = Nexus::new(key);
            let user = n.validate()?;
            let v = serde_json::json!({ "source": source, "user": user, "limits": n.limits() });
            out(json, &v, || {
                format!(
                    "Nexus key from {}: {} ({}), hourly requests left: {}\n",
                    source.describe(),
                    user.name,
                    if user.is_premium { "Premium" } else { "not Premium: downloads need Premium" },
                    n.limits().hourly_remaining.map(|x| x.to_string()).unwrap_or("?".into())
                )
            })?;
        }
        Cmd::Auth { cmd: AuthCmd::Set { key } } => {
            let key = match key {
                Some(k) => {
                    eprintln!(
                        "warning: passing a Nexus API key on the command line leaks it into shell history; prefer `pipmod auth set` with stdin"
                    );
                    k
                }
                None => {
                    eprintln!(
                        "Paste the Nexus API key (from https://www.nexusmods.com/settings/api-keys), then Enter:"
                    );
                    let mut line = String::new();
                    std::io::stdin().lock().read_line(&mut line)?;
                    line
                }
            };
            let user = Nexus::new(key.trim()).validate().context("Nexus did not accept that key")?;
            let path = config::save_key(&key)?;
            out(json, &serde_json::json!({ "saved": path, "user": user.name, "premium": user.is_premium }), || {
                format!("Saved for {} to {}\n", user.name, path.display())
            })?;
        }
        Cmd::Search { terms, count } => {
            let n = Nexus::from_config()?;
            let hits = n.search(&terms.join(" "), count)?;
            out(json, &hits, || {
                hits.iter()
                    .map(|h| {
                        format!(
                            "{:>7}  {}{}\n         {}\n",
                            h.mod_id,
                            h.name,
                            h.endorsements.map(|e| format!("  ({e} endorsements)")).unwrap_or_default(),
                            h.summary.as_deref().unwrap_or("").replace('\n', " ")
                        )
                    })
                    .collect()
            })?;
        }
        Cmd::Mod { id, all } => {
            let n = Nexus::from_config()?;
            let info = n.mod_info(id)?;
            let mut files = n.mod_files(id)?;
            if !all {
                files.retain(|f| f.is_current());
            }
            files.sort_by_key(|f| std::cmp::Reverse(f.uploaded_timestamp));
            let v = serde_json::json!({ "mod": info, "files": files });
            out(json, &v, || {
                let mut s = format!(
                    "{} v{} by {} (nexus {}){}\n{}\n\nFiles:\n",
                    info.name.as_deref().unwrap_or("?"),
                    info.version.as_deref().unwrap_or("?"),
                    info.author.as_deref().unwrap_or("?"),
                    id,
                    if info.available { "" } else { "  [NOT AVAILABLE]" },
                    info.summary.as_deref().unwrap_or("").trim()
                );
                for f in &files {
                    s += &format!(
                        "  #{:<8} {} [{}] v{} {}{}\n",
                        f.file_id,
                        f.name,
                        f.category(),
                        f.version.as_deref().unwrap_or("?"),
                        f.size_bytes().map(mb).unwrap_or_default(),
                        if f.is_primary { "  (primary)" } else { "" }
                    );
                }
                s
            })?;
        }
        Cmd::Instance { instance, list } => {
            if list {
                let l = Instance::list_global();
                out(json, &l, || l.iter().map(|(n, p)| format!("{n}  {}\n", p.display())).collect())?;
            } else {
                let i = Instance::find(instance.as_deref())?;
                let running = mo2::mo2_running();
                let v = serde_json::json!({ "instance": i, "mo2_running": running });
                out(json, &v, || {
                    format!(
                        "Instance: {}\nGame: {} at {}\nProfile: {}\nMods: {}\nDownloads: {}\nMO2 running: {}\n",
                        i.base_dir.display(),
                        i.game_name.as_deref().unwrap_or("?"),
                        i.game_path.as_ref().map(|p| p.display().to_string()).unwrap_or("?".into()),
                        i.selected_profile.as_deref().unwrap_or("?"),
                        i.mods_dir.display(),
                        i.downloads_dir.display(),
                        if running { "yes (close it before apply)" } else { "no" }
                    )
                })?;
            }
        }
        Cmd::Recipe { cmd: RecipeCmd::Check { recipe } } => {
            let r = Recipe::load(&recipe)?;
            let warnings = r.validate()?;
            let v = serde_json::json!({ "ok": true, "mods": r.mods.len(), "warnings": warnings });
            out(json, &v, || {
                let mut s = format!("{}: {} mods, valid.\n", r.pack.name, r.mods.len());
                for w in &warnings {
                    s += &format!("  warning: {w}\n");
                }
                s
            })?;
        }
        Cmd::Plan { recipe } => {
            let parsed = Recipe::load(&recipe)?;
            let needs_nexus = parsed.mods.iter().any(|m| m.enabled && m.nexus.is_some());
            let (l, warnings, limits) = if needs_nexus {
                let n = Nexus::from_config()?;
                let (l, warnings) = lock::plan(&recipe, &n)?;
                (l, warnings, Some(n.limits()))
            } else {
                let n = Nexus::new("");
                let (l, warnings) = lock::plan(&recipe, &n)?;
                (l, warnings, None)
            };
            let lp = lock::lock_path(&recipe);
            l.save(&lp)?;
            let v = serde_json::json!({ "lock": lp, "warnings": warnings, "plan": l, "nexus_limits": limits });
            out(json, &v, || {
                let mut s = format!("Plan for {} written to {}\n\n", l.pack, lp.display());
                for m in &l.mods {
                    s += &format!(
                        "{} [{:?}]{}\n",
                        m.name,
                        m.target,
                        m.nexus_mod
                            .map(|id| format!(
                                " nexus {id}: {} v{}",
                                m.nexus_name.as_deref().unwrap_or("?"),
                                m.version.as_deref().unwrap_or("?")
                            ))
                            .unwrap_or_default()
                    );
                    for f in &m.files {
                        s += &format!(
                            "    {} ({}) {}\n",
                            f.display_name,
                            f.file_name,
                            f.size.map(mb).unwrap_or_default()
                        );
                    }
                    for w in &m.warnings {
                        s += &format!("    warning: {w}\n");
                    }
                }
                s += &format!("\nTotal download: {}\n", mb(l.total_download_bytes()));
                for w in &warnings {
                    s += &format!("warning: {w}\n");
                }
                s
            })?;
        }
        Cmd::Apply { path, instance, profile, dry_run, force, ignore_running, replace_foreign } => {
            let l = load_lock(&path)?;
            let inst = Instance::find(instance.as_deref())?;
            let opts = Options { profile, dry_run, force, ignore_running, replace_foreign, partial: false };
            let state = apply::State::load(&inst).unwrap_or_default();
            let needs_nexus =
                !dry_run && apply::needs_nexus_fetch(&l, &state, &inst, opts.profile.as_deref(), opts.partial);
            let report = if needs_nexus {
                let n = Nexus::from_config()?;
                apply::apply(&l, &inst, &n, &opts, &|m| eprintln!("{m}"))?
            } else {
                apply::apply(&l, &inst, &Nexus::new(""), &opts, &|m| eprintln!("{m}"))?
            };
            out(json, &report, || print_report(&report))?;
            if report.check.as_ref().is_some_and(|c| !c.is_clean()) {
                return Ok(2);
            }
        }
        Cmd::Fomod { archive, subdir } => {
            use pip_core::archive::FomodProbe;
            match pip_core::archive::read_fomod_config(&archive, subdir.as_deref())? {
                FomodProbe::Xml(bytes) => {
                    let m = fomod::parse(&bytes)?;
                    out(json, &m, || fomod_text(&m))?;
                }
                FomodProbe::Plain => out(json, &serde_json::json!({ "fomod": false }), || {
                    "No FOMOD installer; it installs as a plain mod.\n".into()
                })?,
                FomodProbe::ScriptInstaller(script) => {
                    bail!("this archive uses a C# script installer ({script}), which pipmod cannot run");
                }
                FomodProbe::NeedsFullExtract => {
                    let mut n = 0u64;
                    let dir = loop {
                        let candidate = std::env::temp_dir().join(format!(
                            "pip-fomod-{}-{}-{n}",
                            std::process::id(),
                            pip_core::paths::timestamp()
                        ));
                        match std::fs::create_dir(&candidate) {
                            Ok(()) => break candidate,
                            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                            Err(e) => return Err(e.into()),
                        }
                    };
                    let result = (|| -> Result<()> {
                        pip_core::archive::extract(&archive, &dir)?;
                        match layout::detect(&dir, subdir.as_deref())?.0 {
                            layout::Layout::Fomod { config, .. } => {
                                let m = fomod::load(&config)?;
                                out(json, &m, || fomod_text(&m))
                            }
                            layout::Layout::Data { .. } => out(json, &serde_json::json!({ "fomod": false }), || {
                                "No FOMOD installer; it installs as a plain mod.\n".into()
                            }),
                        }
                    })();
                    pip_core::paths::remove_dir_all_force(&dir).ok();
                    result?;
                }
            }
        }
        Cmd::Install { archive, name, choices, subdir, instance, profile, force, ignore_running, replace_foreign } => {
            let l = apply::single_archive_lock(&archive, &name, parse_choices(&choices)?, subdir)?;
            let inst = Instance::find(instance.as_deref())?;
            let opts = Options { profile, dry_run: false, force, ignore_running, replace_foreign, partial: true };
            let report = apply::apply(&l, &inst, &Nexus::new(""), &opts, &|m| eprintln!("{m}"))?;
            out(json, &report, || print_report(&report))?;
            if report.check.as_ref().is_some_and(|c| !c.is_clean()) {
                return Ok(2);
            }
        }
        Cmd::Check { instance, profile } => {
            let inst = Instance::find(instance.as_deref())?;
            let h = apply::health(&inst, profile.as_deref())?;
            out(json, &h, || {
                let mut s = format!("Profile {}\n", h.profile);
                s += &check_text(&h.plugins);
                for w in &h.warnings {
                    s += &format!("warning: {w}\n");
                }
                s
            })?;
            if !h.plugins.is_clean() {
                return Ok(2);
            }
        }
        Cmd::Sort { instance, profile, force, ignore_running } => {
            let inst = Instance::find(instance.as_deref())?;
            let opts = Options { profile, force, ignore_running, ..Default::default() };
            let report = apply::fix_order(&inst, &opts)?;
            out(json, &report, || print_report(&report))?;
            if report.check.as_ref().is_some_and(|c| !c.is_clean()) {
                return Ok(2);
            }
        }
        Cmd::Recover { instance, confirm } => {
            let inst = Instance::find(instance.as_deref())?;
            if confirm {
                let rep = apply::recover_game_root_journal(&inst)?;
                out(json, &rep, || {
                    let mut s = format!("Recovered interrupted game-folder install of {}.\n", rep.mod_name);
                    if !rep.restored.is_empty() {
                        s += &format!("  Restored ({}): {}\n", rep.restored.len(), rep.restored.join(", "));
                    }
                    if !rep.removed.is_empty() {
                        s += &format!("  Removed newly created ({}): {}\n", rep.removed.len(), rep.removed.join(", "));
                    }
                    s += "  Verified on-disk state and cleared the recovery journal.\n";
                    s
                })?;
            } else {
                let pending = apply::inspect_pending_install(&inst)?;
                out(json, &pending, || match &pending {
                    None => "No interrupted installation needs recovery.\n".into(),
                    Some(p) => {
                        let mut s = format!("{}\n", p.message);
                        if !p.overwritten.is_empty() || !p.removed.is_empty() {
                            let all: Vec<&str> =
                                p.overwritten.iter().chain(p.removed.iter()).map(String::as_str).collect();
                            s += &format!("  Would restore ({}): {}\n", all.len(), all.join(", "));
                        }
                        if !p.created.is_empty() {
                            s += &format!(
                                "  Would remove newly created ({}): {}\n",
                                p.created.len(),
                                p.created.join(", ")
                            );
                        }
                        for c in &p.conflicts {
                            s += &format!("  CONFLICT: {c}\n");
                        }
                        if p.recoverable {
                            s += "  Run `pipmod recover --confirm` to perform this recovery.\n";
                        }
                        s
                    }
                })?;
                if pending.is_some() {
                    return Ok(2);
                }
            }
        }
    }
    Ok(0)
}

fn fomod_text(m: &fomod::Module) -> String {
    let mut s = format!("FOMOD: {}\n", if m.name.is_empty() { "(unnamed)" } else { &m.name });
    for st in &m.steps {
        s += &format!(
            "\nStep \"{}\"{}\n",
            st.name,
            if st.visible.is_some() { "  (only shown on some choices)" } else { "" }
        );
        for g in &st.groups {
            s += &format!("  Group \"{}\" {:?}\n", g.name, g.kind);
            for p in &g.plugins {
                let t = match &p.type_desc {
                    fomod::TypeDesc::Fixed(t) => format!("{t:?}"),
                    fomod::TypeDesc::Dependent { default, .. } => format!("{default:?}, depends on other files"),
                };
                let d = p.description.split_whitespace().collect::<Vec<_>>().join(" ");
                let d =
                    if d.chars().count() > 100 { format!("{}...", d.chars().take(100).collect::<String>()) } else { d };
                s += &format!("    - \"{}\" [{t}] {d}\n", p.name);
            }
        }
    }
    s += "\nRecipe syntax: fomod = { \"Group\" = [\"Option\"] }  (use \"Step/Group\" if a group name repeats)\n";
    s
}

fn main() {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            let exit =
                if matches!(e.kind(), clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion) {
                    0
                } else {
                    1
                };
            let _ = e.print();
            std::process::exit(exit);
        }
    };
    let json = cli.json;
    match run(cli) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            if json {
                println!("{}", serde_json::json!({ "error": format!("{e:#}") }));
            } else {
                eprintln!("error: {e:#}");
            }
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn choices_group_by_key() {
        let m = parse_choices(&["Version=Full".into(), "Main/Extras = A".into(), "Main/Extras=B".into()]).unwrap();
        assert_eq!(m["Version"], vec!["Full"]);
        assert_eq!(m["Main/Extras"], vec!["A", "B"]);
        assert!(parse_choices(&["nope".into()]).is_err());
    }

    #[test]
    fn recover_command_parses_with_and_without_confirm() {
        let dry = Cli::try_parse_from(["pipmod", "recover"]).unwrap();
        assert!(matches!(dry.cmd, Cmd::Recover { confirm: false, .. }));
        let confirmed = Cli::try_parse_from(["pipmod", "recover", "--confirm"]).unwrap();
        assert!(matches!(confirmed.cmd, Cmd::Recover { confirm: true, .. }));
    }
}
