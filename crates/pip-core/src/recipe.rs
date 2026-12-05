//! Recipes: the hand-editable modlist that everything else serves.
//!
//! A recipe says what a pack should contain and why. It never contains
//! download URLs from Nexus or resolved file IDs unless the author pins
//! them; `pipnv plan` resolves those into a lock file next to the recipe.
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
        let recipe: Recipe = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        Ok(recipe)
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
