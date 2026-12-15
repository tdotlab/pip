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

fn is_numeric_ipv4_label(part: &str) -> bool {
    if part.is_empty() {
        return false;
    }
    if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
        !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())
    } else {
        part.bytes().all(|b| b.is_ascii_digit())
    }
}

fn looks_like_noncanonical_ipv4(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.is_empty() || parts.len() > 4 || !parts.iter().all(|p| is_numeric_ipv4_label(p)) {
        return false;
    }
    // Canonical IPv4 has 4 decimal octets with no leading zeros (other than "0") and parses as Ipv4Addr.
    let canonical = parts.len() == 4
        && parts.iter().all(|p| !p.starts_with("0x") && !p.starts_with("0X") && (p.len() == 1 || !p.starts_with('0')))
        && host.parse::<std::net::Ipv4Addr>().is_ok();
    !canonical
}

/// Check a download or recipe URL: must be HTTPS with a non-empty host,
/// no embedded credentials, and no localhost/loopback/private/link-local IP.
pub fn validate_url(url: &str) -> Result<()> {
    let rest = url.strip_prefix("https://").ok_or_else(|| anyhow::anyhow!("URL must use https://: {url}"))?;
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("URL contains whitespace or control characters: {url}");
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains(['@', '\\']) {
        bail!("URL has an invalid host: {url}");
    }
    let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
        let Some((h, after)) = inner.split_once(']') else {
            bail!("URL has an invalid IPv6 host: {url}");
        };
        if h.contains('%') || h.parse::<std::net::Ipv6Addr>().is_err() {
            bail!("URL has an invalid IPv6 host: {url}");
        }
        let port = if after.is_empty() {
            None
        } else if let Some(p) = after.strip_prefix(':') {
            Some(p)
        } else {
            bail!("URL has an invalid host: {url}");
        };
        (h, port)
    } else if let Some((h, p)) = authority.split_once(':') {
        if p.contains(':') {
            bail!("URL has an invalid host: {url}");
        }
        (h, Some(p))
    } else {
        (authority, None)
    };
    if let Some(p) = port
        && p.parse::<u16>().is_err()
    {
        bail!("URL has an invalid port: {url}");
    }
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty() || lower == "localhost" || lower.ends_with(".localhost") || lower.ends_with(".local") {
        bail!("URL host \"{host}\" is not allowed");
    }
    if looks_like_noncanonical_ipv4(&lower) {
        bail!("URL host \"{host}\" is not allowed");
    }
    if let Ok(ip) = lower.parse::<std::net::IpAddr>()
        && is_disallowed_ip(ip)
    {
        bail!("URL IP \"{ip}\" is not allowed");
    }
    Ok(())
}

pub fn is_disallowed_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || (v4.octets()[0] == 100 && (64..=127).contains(&v4.octets()[1])) // CGNAT
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_disallowed_ip(std::net::IpAddr::V4(v4));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || ((v6.segments()[0] & 0xfe00) == 0xfc00) // unique local fc00::/7
                || ((v6.segments()[0] & 0xffc0) == 0xfe80) // link-local fe80::/10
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
            } else if let Err(e) = crate::paths::check_single_name(&m.name, "mod folder name") {
                problems.push(format!("{at}: {e}"));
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
            if let Some(u) = &m.url
                && let Err(e) = validate_url(u)
            {
                problems.push(format!("{at}: {e}"));
            }
            if let Some(a) = &m.archive {
                if let Err(e) = crate::paths::check_relative(a) {
                    problems.push(format!("{at}: {e}"));
                } else if crate::paths::components(a).is_empty() {
                    problems.push(format!("{at}: archive path is empty"));
                }
            }
            if m.files.iter().any(|f| matches!(f, FileSel::Name(n) if n.trim().is_empty())) {
                problems.push(format!("{at}: `files` cannot contain an empty file selector"));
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
    let item = doc.get_mut("mod").ok_or_else(|| anyhow::anyhow!("the recipe has no [[mod]] entries"))?;
    if let Some(mods) = item.as_array_of_tables_mut() {
        let entry = mods
            .iter_mut()
            .find(|t| t.get("name").and_then(|v| v.as_str()).is_some_and(|n| n.eq_ignore_ascii_case(name)))
            .ok_or_else(|| anyhow::anyhow!("no mod named \"{name}\" in the recipe"))?;
        if enabled {
            entry.remove("enabled");
        } else {
            entry["enabled"] = toml_edit::value(false);
        }
    } else if let Some(arr) = item.as_value_mut().and_then(|v| v.as_array_mut()) {
        let entry = arr
            .iter_mut()
            .filter_map(|v| v.as_inline_table_mut())
            .find(|t| t.get("name").and_then(|v| v.as_str()).is_some_and(|n| n.eq_ignore_ascii_case(name)))
            .ok_or_else(|| anyhow::anyhow!("no mod named \"{name}\" in the recipe"))?;
        if enabled {
            entry.remove("enabled");
        } else {
            entry.insert("enabled", false.into());
        }
    } else {
        bail!("the recipe has no [[mod]] entries");
    }
    Ok(doc.to_string())
}

fn target_label(t: Target) -> &'static str {
    match t {
        Target::Data => "data",
        Target::GameRoot => "game-root",
        Target::Manual => "manual",
    }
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
        let mut what: Vec<String> = Vec::new();
        if old.source_label() != m.source_label() {
            what.push(format!("source: {} -> {}", old.source_label(), m.source_label()));
        }
        if old.files != m.files {
            what.push("files".into());
        }
        if old.fomod != m.fomod {
            what.push("installer choices".into());
        }
        if old.subdir != m.subdir {
            what.push(format!(
                "subdir: {} -> {}",
                old.subdir.as_deref().unwrap_or("(auto)"),
                m.subdir.as_deref().unwrap_or("(auto)")
            ));
        }
        if old.target != m.target {
            what.push(format!("target: {} -> {}", target_label(old.target), target_label(m.target)));
        }
        if old.category != m.category {
            what.push("category".into());
        }
        if old.why != m.why {
            what.push("why".into());
        }
        if old.steps != m.steps {
            what.push("steps".into());
        }
        if old.enabled != m.enabled {
            what.push(if m.enabled { "switched on" } else { "switched off" }.into());
        }
        if prev(&b_shared, &m.name) != prev(&a_shared, &m.name) {
            what.push("moved".into());
        }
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
        assert!(err.contains("cannot be used as a mod folder name"), "{err}");
        assert!(err.contains("exactly one of"), "{err}");
    }

    #[test]
    fn validates_urls_archives_reserved_names_and_files() {
        let r = parse(
            r#"
            [pack]
            name = "t"
            [[mod]]
            name = "CON"
            url = "http://127.0.0.1/mod.zip"
            [[mod]]
            name = "Traversal"
            archive = "../secret.zip"
            [[mod]]
            name = "EmptySel"
            nexus = 1
            files = [""]
            "#,
        );
        let err = r.validate().unwrap_err().to_string();
        assert!(err.contains("CON"), "{err}");
        assert!(err.contains("https://"), "{err}");
        assert!(err.contains("unsafe path"), "{err}");
        assert!(err.contains("empty file selector"), "{err}");
        assert!(validate_url("https://github.com/a/b/releases/download/v1/mod.7z").is_ok());
        assert!(validate_url("https://localhost/mod.zip").is_err());
        assert!(validate_url("https://192.168.1.5/mod.zip").is_err());
        assert!(validate_url("https://[::1]/mod.zip").is_err());
    }

    #[test]
    fn validate_url_blocks_trailing_dot_and_noncanonical_ips() {
        for bad in [
            "https://localhost./mod.zip",
            "https://sub.localhost./mod.zip",
            "https://printer.local./mod.zip",
            "https://127.1/mod.zip",
            "https://2130706433/mod.zip",
            "https://0x7f000001/mod.zip",
            "https://0177.0.0.1/mod.zip",
            "https://[fe80::1%25eth0]/mod.zip",
            "https://[::1/mod.zip",
            "https://example.com:notaport/mod.zip",
        ] {
            assert!(validate_url(bad).is_err(), "accepted unsafe URL: {bad}");
        }
        assert!(validate_url("https://1.1.1.1:443/mod.zip").is_ok());
        assert!(validate_url("https://[2606:4700:4700::1111]:443/mod.zip").is_ok());
    }

    #[test]
    fn diff_details_source_and_target_changes() {
        let before = parse("[pack]\nname='t'\n[[mod]]\nname='A'\nnexus=1\n");
        let after = parse("[pack]\nname='t'\n[[mod]]\nname='A'\nurl='https://example.com/x.7z'\ntarget='game-root'\n");
        let d = diff(&before, &after);
        assert_eq!(d.changes.len(), 1);
        assert!(d.changes[0].1.contains("source: nexus:1 -> url:https://example.com/x.7z"));
        assert!(d.changes[0].1.contains("target: data -> game-root"));
    }

    #[test]
    fn set_enabled_works_case_insensitively_and_on_inline_tables() {
        let text = "mod = [{ name = \"Alpha\", nexus = 1 }]\n\n[pack]\nname = \"t\"\n";
        let off = set_enabled_text(text, "alpha", false).unwrap();
        let r: Recipe = toml::from_str(&off).unwrap();
        assert!(!r.mods[0].enabled);
        let on = set_enabled_text(&off, "ALPHA", true).unwrap();
        let r2: Recipe = toml::from_str(&on).unwrap();
        assert!(r2.mods[0].enabled);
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
