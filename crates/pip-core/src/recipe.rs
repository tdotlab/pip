//! Recipes: the hand-editable modlist that everything else serves.
//!
//! A recipe says what a pack should contain and why. It never contains
//! download URLs from Nexus or resolved file IDs unless the author pins
//! them; `pipmod plan` resolves those into a lock file next to the recipe.
//!
//! ```toml
//! [pack]
//! name = "Lean Vanilla+"
//!
//! [[mod]]
//! name = "JIP LN NVSE Plugin"
//! nexus = 58277
//! files = ["JIP LN NVSE Plugin", "JIP LN Settings INI"]
//! why = "Engine fixes and functions half the mod scene depends on."
//! ```

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub pack: Pack,
    #[serde(default, rename = "mod")]
    pub mods: Vec<ModEntry>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pack {
    pub name: String,
    #[serde(default = "default_game")]
    pub game: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
}

fn default_game() -> String {
    "falloutnv".into()
}

/// Where a mod's files go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Target {
    /// Installed as an MO2 mod (the normal case).
    #[default]
    Data,
    /// Copied into the game folder itself (xNVSE). Pip keeps a manifest.
    GameRoot,
    /// Pip cannot do it (patchers, tools). The steps are shown to the user.
    Manual,
}

/// Which Nexus file to take: a pinned file ID or a name to match.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum FileSel {
    Id(u64),
    Name(String),
}

impl std::fmt::Display for FileSel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FileSel::Id(id) => write!(f, "file #{id}"),
            FileSel::Name(n) => write!(f, "\"{n}\""),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModEntry {
    /// Display name and MO2 mod folder name.
    pub name: String,
    /// Nexus mod ID on the New Vegas domain.
    #[serde(default)]
    pub nexus: Option<u64>,
    /// Direct download URL for things not on Nexus.
    #[serde(default)]
    pub url: Option<String>,
    /// Local archive path (relative to the recipe) for manual downloads.
    #[serde(default)]
    pub archive: Option<String>,
    /// Nexus files to install, in order, merged into one MO2 mod.
    /// Empty means "the mod's primary main file".
    #[serde(default)]
    pub files: Vec<FileSel>,
    #[serde(default)]
    pub target: Target,
    /// Folder inside the archive to treat as the Data root, if Pip guesses wrong,
    /// or the `.fomod` package to use when it holds several.
    #[serde(default)]
    pub subdir: Option<String>,
    /// FOMOD choices: "Group" or "Step/Group" mapped to plugin names.
    #[serde(default)]
    pub fomod: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub category: Option<String>,
    /// Why this mod is in the pack. Agents must fill this in.
    #[serde(default)]
    pub why: Option<String>,
    /// For `target = "manual"`: what the user has to do.
    #[serde(default)]
    pub steps: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

impl ModEntry {
    pub fn source_label(&self) -> String {
        if let Some(id) = self.nexus {
            format!("nexus:{id}")
        } else if let Some(u) = &self.url {
            format!("url:{u}")
        } else if let Some(a) = &self.archive {
            format!("archive:{a}")
        } else {
            "manual".into()
        }
    }
}

impl Recipe {
    pub fn load(path: &Path) -> Result<Recipe> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Recipe::parse(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Recipe> {
        Ok(toml::from_str(text)?)
    }

    /// Offline validation. Returns warnings; errors are returned as `Err`.
    pub fn validate(&self) -> Result<Vec<String>> {
        let mut problems = Vec::new();
        let mut warnings = Vec::new();
        if !self.pack.game.eq_ignore_ascii_case("falloutnv") {
            problems.push(format!("pack.game is \"{}\"; only \"falloutnv\" is supported", self.pack.game));
        }
        if self.pack.name.trim().is_empty() {
            problems.push("pack.name is empty".into());
        }
        let mut seen = HashSet::new();
        for (i, m) in self.mods.iter().enumerate() {
            let at = format!("mod #{} ({})", i + 1, m.name);
            if m.name.trim().is_empty() {
                problems.push(format!("mod #{} has no name", i + 1));
            }
            if let Some(bad) = m.name.chars().find(|c| "<>:\"/\\|?*".contains(*c) || c.is_control()) {
                problems.push(format!("{at}: name contains '{bad}', which cannot be a folder name"));
            }
            if m.name.ends_with('.') || m.name.ends_with(' ') {
                problems.push(format!("{at}: name cannot end with a dot or space on Windows"));
            }
            if !seen.insert(m.name.to_lowercase()) {
                problems.push(format!("{at}: duplicate name"));
            }
            let sources = [m.nexus.is_some(), m.url.is_some(), m.archive.is_some()].iter().filter(|b| **b).count();
            match m.target {
                Target::Manual => {
                    if m.steps.as_deref().unwrap_or("").trim().is_empty() {
                        problems.push(format!("{at}: target \"manual\" needs `steps`"));
                    }
                }
                _ => {
                    if sources != 1 {
                        problems.push(format!("{at}: needs exactly one of `nexus`, `url`, `archive` (has {sources})"));
                    }
                }
            }
            if m.nexus.is_none() && !m.files.is_empty() {
                problems.push(format!("{at}: `files` only applies to Nexus mods"));
            }
            if m.target == Target::GameRoot && !m.fomod.is_empty() {
                problems.push(format!("{at}: FOMOD choices are not supported for game-root installs"));
            }
            if let Some(s) = &m.subdir
                && let Err(e) = crate::paths::check_relative(s)
            {
                problems.push(format!("{at}: {e}"));
            }
            if m.why.as_deref().unwrap_or("").trim().is_empty() && m.target != Target::Manual {
                warnings.push(format!("{at}: no `why`"));
            }
        }
        if !problems.is_empty() {
            bail!("recipe has problems:\n  - {}", problems.join("\n  - "));
        }
        Ok(warnings)
    }
}

/// Turn one mod of a recipe file on or off, keeping the file's comments and
/// layout. `enabled = true` is the default, so turning a mod on removes the key.
pub fn set_enabled(path: &Path, name: &str, enabled: bool) -> Result<()> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let out = set_enabled_text(&text, name, enabled)?;
    crate::mo2::write_atomic(path, &out)
}

fn set_enabled_text(text: &str, name: &str, enabled: bool) -> Result<String> {
    let mut doc: toml_edit::DocumentMut = text.parse().context("parsing the recipe")?;
    let mods = doc
        .get_mut("mod")
        .and_then(|m| m.as_array_of_tables_mut())
        .ok_or_else(|| anyhow::anyhow!("the recipe has no [[mod]] entries"))?;
    let entry = mods
        .iter_mut()
        .find(|t| t.get("name").and_then(|v| v.as_str()) == Some(name))
        .ok_or_else(|| anyhow::anyhow!("no mod named \"{name}\" in the recipe"))?;
    if enabled {
        entry.remove("enabled");
    } else {
        entry["enabled"] = toml_edit::value(false);
    }
    Ok(doc.to_string())
}

/// What an edit did to a recipe's mod list, by mod name.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct RecipeDiff {
    /// New mods, each with the name of the mod it now follows (None: first).
    pub adds: Vec<(Option<String>, String)>,
    pub removes: Vec<String>,
    /// Mods in both, with what changed about them in plain words.
    pub changes: Vec<(String, String)>,
}

impl RecipeDiff {
    pub fn is_empty(&self) -> bool {
        self.adds.is_empty() && self.removes.is_empty() && self.changes.is_empty()
    }
}

/// Compare two versions of a recipe. A mod whose neighbour among the mods
/// both versions share is different counts as moved.
pub fn diff(before: &Recipe, after: &Recipe) -> RecipeDiff {
    let names = |r: &Recipe| r.mods.iter().map(|m| m.name.clone()).collect::<Vec<_>>();
    let (b_names, a_names) = (names(before), names(after));
    let mut d = RecipeDiff::default();
    for (i, m) in after.mods.iter().enumerate() {
        if !b_names.contains(&m.name) {
            d.adds.push((i.checked_sub(1).map(|j| a_names[j].clone()), m.name.clone()));
        }
    }
    d.removes = b_names.iter().filter(|n| !a_names.contains(n)).cloned().collect();
    let shared = |v: &[String], other: &[String]| v.iter().filter(|n| other.contains(n)).cloned().collect::<Vec<_>>();
    let (b_shared, a_shared) = (shared(&b_names, &a_names), shared(&a_names, &b_names));
    let prev =
        |v: &[String], n: &str| v.iter().position(|x| x == n).and_then(|i| i.checked_sub(1)).map(|i| v[i].clone());
    for m in &after.mods {
        let Some(old) = before.mods.iter().find(|x| x.name == m.name) else { continue };
        let what: Vec<&str> = [
            ("source", old.source_label() != m.source_label()),
            ("files", old.files != m.files),
            ("installer choices", old.fomod != m.fomod || old.subdir != m.subdir),
            ("target", old.target != m.target),
            ("category", old.category != m.category),
            ("why", old.why != m.why),
            ("steps", old.steps != m.steps),
            (if m.enabled { "switched on" } else { "switched off" }, old.enabled != m.enabled),
            ("moved", prev(&b_shared, &m.name) != prev(&a_shared, &m.name)),
        ]
        .into_iter()
        .filter_map(|(label, changed)| changed.then_some(label))
        .collect();
        if !what.is_empty() {
            d.changes.push((m.name.clone(), what.join(", ")));
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_reports_adds_removes_and_changes() {
        let before = parse(
            r#"
            [pack]
            name = "t"
            [[mod]]
            name = "A"
            nexus = 1
            [[mod]]
            name = "B"
            nexus = 2
            [[mod]]
            name = "C"
            nexus = 3
            "#,
        );
        let after = parse(
            r#"
            [pack]
            name = "t"
            [[mod]]
            name = "New first"
            nexus = 9
            [[mod]]
            name = "C"
            nexus = 3
            files = ["Main"]
            [[mod]]
            name = "A"
            nexus = 1
            enabled = false
            [[mod]]
            name = "D"
            nexus = 4
            "#,
        );
        let d = diff(&before, &after);
        assert_eq!(d.adds, vec![(None, "New first".to_string()), (Some("A".to_string()), "D".to_string())]);
        assert_eq!(d.removes, vec!["B".to_string()]);
        assert_eq!(
            d.changes,
            vec![("C".to_string(), "files, moved".to_string()), ("A".to_string(), "switched off, moved".to_string())]
        );
        assert!(diff(&before, &before).is_empty());
    }

    fn parse(s: &str) -> Recipe {
        toml::from_str(s).unwrap()
    }

    #[test]
    fn parses_mixed_file_selectors() {
        let r = parse(
            r#"
            [pack]
            name = "t"
            [[mod]]
            name = "JIP"
            nexus = 58277
            files = ["JIP LN NVSE Plugin", 12345]
            why = "x"
            "#,
        );
        assert_eq!(r.mods[0].files, vec![FileSel::Name("JIP LN NVSE Plugin".into()), FileSel::Id(12345)]);
        assert_eq!(r.mods[0].target, Target::Data);
        assert!(r.validate().unwrap().is_empty());
    }

    #[test]
    fn rejects_bad_names_and_sources() {
        let r = parse(
            r#"
            [pack]
            name = "t"
            [[mod]]
            name = "a/b"
            nexus = 1
            url = "https://x"
            [[mod]]
            name = "A/B"
            "#,
        );
        let err = r.validate().unwrap_err().to_string();
        assert!(err.contains("cannot be a folder name"), "{err}");
        assert!(err.contains("exactly one of"), "{err}");
    }

    #[test]
    fn manual_needs_steps_and_unknown_keys_fail() {
        let r = parse(
            r#"
            [pack]
            name = "t"
            [[mod]]
            name = "4GB Patcher"
            nexus = 62552
            target = "manual"
            "#,
        );
        assert!(r.validate().unwrap_err().to_string().contains("needs `steps`"));
        let bad: Result<Recipe, _> = toml::from_str("[pack]\nname='t'\n[[mod]]\nname='x'\nnexsu=1\n");
        assert!(bad.is_err());
    }

    #[test]
    fn missing_why_is_a_warning() {
        let r = parse("[pack]\nname='t'\n[[mod]]\nname='x'\nnexus=1\n");
        assert_eq!(r.validate().unwrap().len(), 1);
    }

    #[test]
    fn set_enabled_keeps_comments() {
        let text = "# My pack
[pack]
name = \"t\"

# Bug fixes
[[mod]]
name = \"A\"
nexus = 1 # pinned

[[mod]]
name = \"B\"
nexus = 2
";
        let off = set_enabled_text(text, "A", false).unwrap();
        assert!(off.contains("# Bug fixes") && off.contains("nexus = 1 # pinned"), "{off}");
        let r: Recipe = toml::from_str(&off).unwrap();
        assert!(!r.mods[0].enabled && r.mods[1].enabled);
        let on = set_enabled_text(&off, "A", true).unwrap();
        assert_eq!(on, text);
        assert!(set_enabled_text(text, "C", false).is_err());
    }
}
