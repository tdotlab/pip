//! FOMOD installers (`fomod/ModuleConfig.xml`), the scripted installers
//! many New Vegas mods use instead of a plain archive.
//!
//! Pip parses the config, resolves it against choices from the recipe
//! (`fomod = { "Group" = ["Plugin"] }`, or `"Step/Group"` when a group name
//! repeats), and copies the selected files. Groups the recipe does not
//! mention get the installer's defaults, and those defaults are reported so
//! an agent can show the user what was picked on their behalf.

use anyhow::{Context, Result, anyhow, bail};
use roxmltree::{Document, Node, ParsingOptions};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FileItem {
    pub source: String,
    /// None: same as source. Some(""): the mod root.
    pub destination: Option<String>,
    pub is_folder: bool,
    pub priority: i64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub always_install: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub install_if_usable: bool,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub enum PluginType {
    Required,
    Optional,
    Recommended,
    NotUsable,
    CouldBeUsable,
}

impl PluginType {
    fn parse(s: &str) -> PluginType {
        match s.to_ascii_lowercase().as_str() {
            "required" => PluginType::Required,
            "recommended" => PluginType::Recommended,
            "notusable" => PluginType::NotUsable,
            "couldbeusable" => PluginType::CouldBeUsable,
            _ => PluginType::Optional,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub enum GroupType {
    SelectAtLeastOne,
    SelectAtMostOne,
    SelectExactlyOne,
    SelectAll,
    SelectAny,
}

impl GroupType {
    fn parse(s: &str) -> GroupType {
        match s.to_ascii_lowercase().as_str() {
            "selectatleastone" => GroupType::SelectAtLeastOne,
            "selectatmostone" => GroupType::SelectAtMostOne,
            "selectexactlyone" => GroupType::SelectExactlyOne,
            "selectall" => GroupType::SelectAll,
            _ => GroupType::SelectAny,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum FileState {
    Missing,
    Inactive,
    Active,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub enum Dep {
    Flag {
        flag: String,
        value: String,
    },
    File {
        file: String,
        state: FileState,
    },
    /// Game, FOMM, NVSE and other version checks. Pip assumes a
    /// VNV-style setup and treats them as satisfied.
    Version {
        kind: String,
    },
    All(Vec<Dep>),
    Any(Vec<Dep>),
}

#[derive(Debug, Clone, Serialize)]
pub enum TypeDesc {
    Fixed(PluginType),
    Dependent { default: PluginType, patterns: Vec<(Dep, PluginType)> },
}

#[derive(Debug, Clone, Serialize)]
pub struct Plugin {
    pub name: String,
    pub description: String,
    pub files: Vec<FileItem>,
    pub flags: Vec<(String, String)>,
    pub type_desc: TypeDesc,
}

#[derive(Debug, Clone, Serialize)]
pub struct Group {
    pub name: String,
    pub kind: GroupType,
    pub plugins: Vec<Plugin>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Step {
    pub name: String,
    pub visible: Option<Dep>,
    pub groups: Vec<Group>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Module {
    pub name: String,
    pub dependencies: Option<Dep>,
    pub required: Vec<FileItem>,
    pub steps: Vec<Step>,
    pub conditional: Vec<(Dep, Vec<FileItem>)>,
}

impl Dep {
    pub fn has_file_dep(&self) -> bool {
        match self {
            Dep::File { .. } => true,
            Dep::All(ds) | Dep::Any(ds) => ds.iter().any(Dep::has_file_dep),
            Dep::Flag { .. } | Dep::Version { .. } => false,
        }
    }
}

impl Module {
    /// True if any visibility, plugin-type, module-level, or conditional rule checks a file state.
    pub fn has_file_deps(&self) -> bool {
        if self.dependencies.as_ref().is_some_and(Dep::has_file_dep) {
            return true;
        }
        for step in &self.steps {
            if step.visible.as_ref().is_some_and(Dep::has_file_dep) {
                return true;
            }
            for g in &step.groups {
                for p in &g.plugins {
                    if let TypeDesc::Dependent { patterns, .. } = &p.type_desc
                        && patterns.iter().any(|(d, _)| d.has_file_dep())
                    {
                        return true;
                    }
                }
            }
        }
        self.conditional.iter().any(|(d, _)| d.has_file_dep())
    }
}

// ---------- parsing ----------

fn decode(bytes: &[u8]) -> String {
    let utf16 = |be: bool, b: &[u8]| {
        let units: Vec<u16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(false, rest),
        [0xFE, 0xFF, rest @ ..] => utf16(true, rest),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        // UTF-16 without a BOM: "<\0" or "\0<".
        [b'<', 0, ..] => utf16(false, bytes),
        [0, b'<', ..] => utf16(true, bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn is(n: &Node, name: &str) -> bool {
    n.is_element() && n.tag_name().name().eq_ignore_ascii_case(name)
}

fn kids<'a, 'i>(n: Node<'a, 'i>, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    n.children().filter(move |c| is(c, name))
}

fn kid<'a, 'i>(n: Node<'a, 'i>, name: &'static str) -> Option<Node<'a, 'i>> {
    kids(n, name).next()
}

fn attr<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.attributes().find(|a| a.name().eq_ignore_ascii_case(name)).map(|a| a.value())
}

fn text(n: Option<Node>) -> String {
    n.map(|n| n.descendants().filter(|d| d.is_text()).map(|d| d.text().unwrap_or("")).collect::<String>())
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn bool_attr(n: Node, name: &str) -> bool {
    attr(n, name).is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
}

fn parse_files(n: Option<Node>) -> Vec<FileItem> {
    let Some(n) = n else { return Vec::new() };
    n.children()
        .filter(|c| is(c, "file") || is(c, "folder"))
        .map(|c| FileItem {
            source: attr(c, "source").unwrap_or("").to_string(),
            destination: attr(c, "destination").map(String::from),
            is_folder: is(&c, "folder"),
            priority: attr(c, "priority").and_then(|p| p.trim().parse().ok()).unwrap_or(0),
            always_install: bool_attr(c, "alwaysInstall"),
            install_if_usable: bool_attr(c, "installIfUsable"),
        })
        .collect()
}

fn parse_dep(n: Node) -> Option<Dep> {
    let name = n.tag_name().name().to_ascii_lowercase();
    match name.as_str() {
        "flagdependency" => Some(Dep::Flag {
            flag: attr(n, "flag").unwrap_or("").to_string(),
            value: attr(n, "value").unwrap_or("").to_string(),
        }),
        "filedependency" => Some(Dep::File {
            file: attr(n, "file").unwrap_or("").to_string(),
            state: match attr(n, "state").unwrap_or("").to_ascii_lowercase().as_str() {
                "active" => FileState::Active,
                "inactive" => FileState::Inactive,
                _ => FileState::Missing,
            },
        }),
        "dependencies" | "visible" | "moduledependencies" => Some(parse_composite(n)),
        n if n.ends_with("dependency") => Some(Dep::Version { kind: n.trim_end_matches("dependency").to_string() }),
        _ => None,
    }
}

fn parse_composite(n: Node) -> Dep {
    let deps: Vec<Dep> = n.children().filter(|c| c.is_element()).filter_map(parse_dep).collect();
    if deps.is_empty() {
        return Dep::All(vec![]);
    }
    if attr(n, "operator").is_some_and(|o| o.eq_ignore_ascii_case("or")) { Dep::Any(deps) } else { Dep::All(deps) }
}

fn sort_by_order<T>(items: &mut [T], order: Option<&str>, name: impl Fn(&T) -> String) {
    match order.map(|o| o.to_ascii_lowercase()) {
        Some(o) if o == "explicit" => {}
        Some(o) if o == "descending" => items.sort_by_key(|i| std::cmp::Reverse(name(i).to_lowercase())),
        _ => items.sort_by_key(|i| name(i).to_lowercase()),
    }
}

fn parse_plugin(p: Node) -> Plugin {
    let type_desc = match kid(p, "typeDescriptor") {
        Some(td) => {
            if let Some(t) = kid(td, "type") {
                TypeDesc::Fixed(PluginType::parse(attr(t, "name").unwrap_or("")))
            } else if let Some(dt) = kid(td, "dependencyType") {
                let default = kid(dt, "defaultType")
                    .and_then(|d| attr(d, "name"))
                    .map(PluginType::parse)
                    .unwrap_or(PluginType::Optional);
                let patterns = kid(dt, "patterns")
                    .map(|ps| {
                        kids(ps, "pattern")
                            .map(|pat| {
                                let dep = kid(pat, "dependencies").map(parse_composite).unwrap_or(Dep::All(vec![]));
                                let t = kid(pat, "type")
                                    .and_then(|t| attr(t, "name"))
                                    .map(PluginType::parse)
                                    .unwrap_or(default);
                                (dep, t)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                TypeDesc::Dependent { default, patterns }
            } else {
                TypeDesc::Fixed(PluginType::Optional)
            }
        }
        None => TypeDesc::Fixed(PluginType::Optional),
    };
    Plugin {
        name: attr(p, "name").unwrap_or("").trim().to_string(),
        description: text(kid(p, "description")),
        files: parse_files(kid(p, "files")),
        flags: kid(p, "conditionFlags")
            .map(|cf| kids(cf, "flag").map(|f| (attr(f, "name").unwrap_or("").to_string(), text(Some(f)))).collect())
            .unwrap_or_default(),
        type_desc,
    }
}

pub fn parse(xml_bytes: &[u8]) -> Result<Module> {
    let text_xml = decode(xml_bytes);
    let opts = ParsingOptions { allow_dtd: true, ..ParsingOptions::default() };
    let doc = Document::parse_with_options(&text_xml, opts).context("ModuleConfig.xml is not valid XML")?;
    let root = doc.root_element();
    if !is(&root, "config") {
        bail!("ModuleConfig.xml root is <{}>, expected <config>", root.tag_name().name());
    }
    let mut steps = Vec::new();
    if let Some(is_) = kid(root, "installSteps") {
        for s in kids(is_, "installStep") {
            let mut groups = Vec::new();
            if let Some(ofg) = kid(s, "optionalFileGroups") {
                for g in kids(ofg, "group") {
                    let mut plugins = Vec::new();
                    let mut order = None;
                    if let Some(ps) = kid(g, "plugins") {
                        order = attr(ps, "order");
                        plugins = kids(ps, "plugin").map(parse_plugin).collect();
                    }
                    sort_by_order(&mut plugins, order, |p| p.name.clone());
                    groups.push(Group {
                        name: attr(g, "name").unwrap_or("").trim().to_string(),
                        kind: GroupType::parse(attr(g, "type").unwrap_or("")),
                        plugins,
                    });
                }
                sort_by_order(&mut groups, attr(ofg, "order"), |g| g.name.clone());
            }
            steps.push(Step {
                name: attr(s, "name").unwrap_or("").trim().to_string(),
                visible: kid(s, "visible").map(parse_composite),
                groups,
            });
        }
        sort_by_order(&mut steps, attr(is_, "order"), |s| s.name.clone());
    }
    let conditional = kid(root, "conditionalFileInstalls")
        .and_then(|c| kid(c, "patterns"))
        .map(|ps| {
            kids(ps, "pattern")
                .map(|p| {
                    (
                        kid(p, "dependencies").map(parse_composite).unwrap_or(Dep::All(vec![])),
                        parse_files(kid(p, "files")),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Module {
        name: text(kid(root, "moduleName")),
        dependencies: kid(root, "moduleDependencies").map(parse_composite),
        required: parse_files(kid(root, "requiredInstallFiles")),
        steps,
        conditional,
    })
}

pub fn load(config: &Path) -> Result<Module> {
    let bytes = std::fs::read(config).with_context(|| format!("reading {}", config.display()))?;
    parse(&bytes).with_context(|| format!("in {}", config.display()))
}

// ---------- resolving ----------

pub struct Env<'a> {
    pub flags: HashMap<String, String>,
    pub file_state: &'a dyn Fn(&str) -> FileState,
}

impl Env<'_> {
    pub fn eval(&self, d: &Dep) -> bool {
        match d {
            Dep::Flag { flag, value } => self.flags.get(flag).map(String::as_str).unwrap_or("") == value,
            Dep::File { file, state } => (self.file_state)(file) == *state,
            Dep::Version { .. } => true,
            Dep::All(ds) => ds.iter().all(|d| self.eval(d)),
            Dep::Any(ds) => ds.iter().any(|d| self.eval(d)),
        }
    }

    pub fn plugin_type(&self, p: &Plugin) -> PluginType {
        match &p.type_desc {
            TypeDesc::Fixed(t) => *t,
            TypeDesc::Dependent { default, patterns } => {
                patterns.iter().find(|(d, _)| self.eval(d)).map(|(_, t)| *t).unwrap_or(*default)
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Choice {
    pub step: String,
    pub group: String,
    pub selected: Vec<String>,
    /// True when Pip picked the installer's defaults (the recipe was silent).
    pub defaulted: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Resolution {
    pub files: Vec<FileItem>,
    pub choices: Vec<Choice>,
    pub notes: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub file_deps: BTreeMap<String, FileState>,
}

fn find_choice<'c>(
    choices: &'c BTreeMap<String, Vec<String>>,
    step: &str,
    group: &str,
    ambiguous_groups: &HashSet<String>,
    used: &mut HashSet<String>,
    problems: &mut Vec<String>,
) -> Option<&'c Vec<String>> {
    let full = format!("{step}/{group}");
    if let Some((k, v)) = choices.iter().find(|(k, _)| k.eq_ignore_ascii_case(&full)) {
        used.insert(k.clone());
        return Some(v);
    }
    if let Some((k, v)) = choices.iter().find(|(k, _)| k.eq_ignore_ascii_case(group)) {
        used.insert(k.clone());
        if ambiguous_groups.contains(&group.to_ascii_lowercase()) {
            problems.push(format!("choice \"{k}\" matches multiple groups named \"{group}\"; use \"{step}/{group}\""));
            return None;
        }
        return Some(v);
    }
    None
}

/// Walk the installer as a user would, applying recipe choices.
pub fn resolve(
    m: &Module,
    choices: &BTreeMap<String, Vec<String>>,
    file_state: &dyn Fn(&str) -> FileState,
) -> Result<Resolution> {
    let seen_deps = std::cell::RefCell::new(BTreeMap::new());
    let tracked = |file: &str| {
        let s = file_state(file);
        seen_deps.borrow_mut().insert(file.to_ascii_lowercase(), s);
        s
    };
    let mut env = Env { flags: HashMap::new(), file_state: &tracked };
    let mut files = m.required.clone();
    let mut out_choices = Vec::new();
    let mut notes = Vec::new();
    let mut used = HashSet::new();
    let mut problems = Vec::new();
    let mut known_keys = Vec::new();

    let mut group_counts: HashMap<String, usize> = HashMap::new();
    for s in &m.steps {
        for g in &s.groups {
            *group_counts.entry(g.name.to_ascii_lowercase()).or_insert(0) += 1;
        }
    }
    let ambiguous_groups: HashSet<String> = group_counts.into_iter().filter(|(_, n)| *n > 1).map(|(k, _)| k).collect();

    if let Some(d) = &m.dependencies
        && !env.eval(d)
    {
        notes.push("the installer's own dependency check failed (missing master files?); continuing".into());
    }

    for step in &m.steps {
        if let Some(v) = &step.visible
            && !env.eval(v)
        {
            continue;
        }
        for g in &step.groups {
            known_keys.push(format!("{}/{}", step.name, g.name));
            let types: Vec<PluginType> = g.plugins.iter().map(|p| env.plugin_type(p)).collect();
            let usable = |i: usize| types[i] != PluginType::NotUsable;
            let usable_count = (0..g.plugins.len()).filter(|i| usable(*i)).count();
            let mut picked: Vec<usize> = Vec::new();
            let mut defaulted = false;
            let explicit = find_choice(choices, &step.name, &g.name, &ambiguous_groups, &mut used, &mut problems);
            match explicit {
                Some(names) => {
                    for n in names {
                        match g.plugins.iter().position(|p| p.name.eq_ignore_ascii_case(n.trim())) {
                            Some(i) if !usable(i) => {
                                problems.push(format!("{}/{}: \"{n}\" is not usable here", step.name, g.name))
                            }
                            Some(i) => {
                                if !picked.contains(&i) {
                                    picked.push(i)
                                }
                            }
                            None => problems.push(format!(
                                "{}/{}: no option \"{n}\" (options: {})",
                                step.name,
                                g.name,
                                g.plugins.iter().map(|p| format!("\"{}\"", p.name)).collect::<Vec<_>>().join(", ")
                            )),
                        }
                    }
                    for (i, t) in types.iter().enumerate() {
                        if *t == PluginType::Required && !picked.contains(&i) {
                            picked.push(i);
                            notes.push(format!(
                                "{}/{}: \"{}\" is required and was added",
                                step.name, g.name, g.plugins[i].name
                            ));
                        }
                    }
                }
                None => {
                    defaulted = true;
                    if g.kind == GroupType::SelectAll {
                        picked = (0..g.plugins.len()).filter(|i| usable(*i)).collect();
                    } else {
                        let req: Vec<usize> =
                            (0..g.plugins.len()).filter(|i| types[*i] == PluginType::Required).collect();
                        let rec: Vec<usize> =
                            (0..g.plugins.len()).filter(|i| types[*i] == PluginType::Recommended).collect();
                        if matches!(g.kind, GroupType::SelectExactlyOne | GroupType::SelectAtMostOne) {
                            if let Some(&i) = req.first().or_else(|| rec.first()) {
                                picked.push(i);
                            }
                        } else {
                            picked.extend(req);
                            picked.extend(rec);
                        }
                        // Something must be picked: an ordinary option before
                        // one the installer only calls possibly usable.
                        if picked.is_empty()
                            && matches!(g.kind, GroupType::SelectExactlyOne | GroupType::SelectAtLeastOne)
                            && let Some(i) = (0..g.plugins.len())
                                .find(|i| types[*i] == PluginType::Optional)
                                .or_else(|| (0..g.plugins.len()).find(|i| usable(*i)))
                        {
                            picked.push(i);
                        }
                    }
                }
            }
            if g.kind == GroupType::SelectAll {
                let all_usable: Vec<usize> = (0..g.plugins.len()).filter(|i| usable(*i)).collect();
                if explicit.is_some() && picked.len() < all_usable.len() {
                    notes.push(format!(
                        "{}/{}: group is SelectAll, so all usable options were installed",
                        step.name, g.name
                    ));
                }
                picked = all_usable;
            }
            let n = picked.len();
            let bad = if usable_count == 0 {
                if n == 0 {
                    notes.push(format!("{}/{}: no usable options here; skipping group", step.name, g.name));
                }
                false
            } else {
                match g.kind {
                    GroupType::SelectExactlyOne => n != 1,
                    GroupType::SelectAtMostOne => n > 1,
                    GroupType::SelectAtLeastOne => n == 0,
                    _ => false,
                }
            };
            if bad {
                problems.push(format!("{}/{}: {:?} but {} option(s) chosen", step.name, g.name, g.kind, n));
            }
            picked.sort();
            for (i, p) in g.plugins.iter().enumerate() {
                if picked.contains(&i) {
                    files.extend(p.files.iter().cloned());
                    for (k, v) in &p.flags {
                        env.flags.insert(k.clone(), v.clone());
                    }
                } else {
                    files.extend(
                        p.files.iter().filter(|f| f.always_install || (f.install_if_usable && usable(i))).cloned(),
                    );
                }
            }
            out_choices.push(Choice {
                step: step.name.clone(),
                group: g.name.clone(),
                selected: picked.iter().map(|i| g.plugins[*i].name.clone()).collect(),
                defaulted,
            });
        }
    }

    for k in choices.keys() {
        if !used.contains(k) {
            problems.push(format!("choice \"{k}\" matches no group that is shown (groups: {})", known_keys.join(", ")));
        }
    }
    if !problems.is_empty() {
        bail!(
            "FOMOD choices for {}:\n  - {}",
            if m.name.is_empty() { "installer" } else { &m.name },
            problems.join("\n  - ")
        );
    }

    for (dep, fs) in &m.conditional {
        if env.eval(dep) {
            files.extend(fs.iter().cloned());
        }
    }
    drop(env);
    Ok(Resolution { files, choices: out_choices, notes, file_deps: seen_deps.into_inner() })
}

/// Copy resolved files from the extracted archive into `dest` (the MO2 mod
/// folder). Lower priority first so higher priority overwrites.
pub fn install(files: &[FileItem], src_root: &Path, dest: &Path) -> Result<u64> {
    let mut ordered: Vec<&FileItem> = files.iter().collect();
    ordered.sort_by_key(|f| f.priority);
    std::fs::create_dir_all(dest)?;
    let mut n = 0;
    for f in ordered {
        crate::paths::check_relative(&f.source)?;
        let src = if crate::paths::components(&f.source).is_empty() {
            src_root.to_path_buf()
        } else {
            crate::paths::find_ci(src_root, &f.source)
                .ok_or_else(|| anyhow!("installer references \"{}\", which is not in the archive", f.source))?
        };
        let target_rel = match (f.destination.as_deref().map(str::trim), f.is_folder) {
            (None, _) => f.source.clone(),
            (Some(d), true) => d.to_string(),
            (Some(d), false) if d.is_empty() || d == "." || d.ends_with(['/', '\\']) => {
                let name = crate::paths::components(&f.source).last().copied().unwrap_or("").to_string();
                if d.is_empty() || d == "." { name } else { format!("{d}{name}") }
            }
            (Some(d), false) => d.to_string(),
        };
        let target = if crate::paths::components(&target_rel).is_empty() {
            dest.to_path_buf()
        } else {
            crate::paths::join_ci_create(dest, &target_rel)?
        };
        // Avoid copying `fomod/` metadata when `<folder source="" destination=""/>` copies root.
        if f.is_folder && src == src_root {
            for e in std::fs::read_dir(&src)? {
                let e = e?;
                if e.file_name().to_string_lossy().eq_ignore_ascii_case("fomod") {
                    continue;
                }
                let child_target = crate::paths::child_ci(&target, &e.file_name().to_string_lossy())
                    .unwrap_or_else(|| target.join(e.file_name()));
                n += crate::paths::copy_merge(&e.path(), &child_target)?;
            }
        } else {
            n += crate::paths::copy_merge(&src, &target)?;
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <moduleName>Test Mod</moduleName>
  <requiredInstallFiles><folder source="core" destination="" /></requiredInstallFiles>
  <installSteps order="Explicit">
    <installStep name="Main">
      <optionalFileGroups order="Explicit">
        <group name="Textures" type="SelectExactlyOne">
          <plugins order="Explicit">
            <plugin name="2K"><description>Big</description>
              <files><folder source="tex2k" destination="textures" /></files>
              <conditionFlags><flag name="res">2k</flag></conditionFlags>
              <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
            <plugin name="1K"><description>Small</description>
              <files><folder source="tex1k" destination="textures" /></files>
              <conditionFlags><flag name="res">1k</flag></conditionFlags>
              <typeDescriptor><type name="Recommended"/></typeDescriptor></plugin>
          </plugins>
        </group>
        <group name="Patches" type="SelectAny">
          <plugins>
            <plugin name="Zeta Patch"><description/>
              <files><file source="patches/zeta.esp" destination="Zeta.esp" /></files>
              <typeDescriptor><dependencyType><defaultType name="Optional"/>
                <patterns><pattern><dependencies><fileDependency file="Zeta.esm" state="Active"/></dependencies><type name="Recommended"/></pattern></patterns>
              </dependencyType></typeDescriptor></plugin>
            <plugin name="Alpha Patch"><description/>
              <files><file source="patches/alpha.esp" destination="" /></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
          </plugins>
        </group>
      </optionalFileGroups>
    </installStep>
    <installStep name="Only for 2K">
      <visible><flagDependency flag="res" value="2k"/></visible>
      <optionalFileGroups><group name="Extra" type="SelectAll"><plugins>
        <plugin name="Extra"><description/><files><file source="extra.txt"/></files><typeDescriptor><type name="Required"/></typeDescriptor></plugin>
      </plugins></group></optionalFileGroups>
    </installStep>
  </installSteps>
  <conditionalFileInstalls><patterns>
    <pattern><dependencies operator="And"><flagDependency flag="res" value="2k"/></dependencies>
      <files><file source="cond2k.ini" destination="config/cond.ini" priority="5"/></files></pattern>
  </patterns></conditionalFileInstalls>
</config>"#;

    fn none(_: &str) -> FileState {
        FileState::Missing
    }

    #[test]
    fn forced_default_prefers_optional_over_could_be_usable() {
        let xml = r#"<config><installSteps><installStep name="S"><optionalFileGroups>
            <group name="Core" type="SelectExactlyOne"><plugins order="Explicit">
              <plugin name="DLC"><description/><files/><typeDescriptor><type name="CouldBeUsable"/></typeDescriptor></plugin>
              <plugin name="Plain"><description/><files/><typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
            </plugins></group></optionalFileGroups></installStep></installSteps></config>"#;
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("ModuleConfig.xml");
        std::fs::write(&p, xml).unwrap();
        let r = resolve(&load(&p).unwrap(), &BTreeMap::new(), &none).unwrap();
        assert_eq!(r.choices[0].selected, vec!["Plain"]);
    }

    #[test]
    fn parses_utf16_with_bom_and_sorts_ascending_by_default() {
        let mut bytes = vec![0xFF, 0xFE];
        for u in XML.replace("UTF-8", "UTF-16").encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let m = parse(&bytes).unwrap();
        assert_eq!(m.name, "Test Mod");
        assert_eq!(m.steps.len(), 2);
        // "Patches" plugins have no order attribute: ascending.
        let names: Vec<_> = m.steps[0].groups[1].plugins.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["Alpha Patch", "Zeta Patch"]);
        assert_eq!(m.steps[0].groups[0].plugins[0].name, "2K");
    }

    #[test]
    fn defaults_pick_recommended_and_are_reported() {
        let m = parse(XML.as_bytes()).unwrap();
        let r = resolve(&m, &BTreeMap::new(), &none).unwrap();
        assert_eq!(r.choices[0].selected, vec!["1K"]);
        assert!(r.choices[0].defaulted);
        assert!(r.choices[1].selected.is_empty());
        assert_eq!(r.choices.len(), 2, "2K-only step must stay hidden");
        // Dependent type turns Recommended when Zeta.esm is active.
        let active = |f: &str| if f.eq_ignore_ascii_case("zeta.esm") { FileState::Active } else { FileState::Missing };
        let r = resolve(&m, &BTreeMap::new(), &active).unwrap();
        assert_eq!(r.choices[1].selected, vec!["Zeta Patch"]);
    }

    #[test]
    fn explicit_choices_flags_visibility_and_conditionals() {
        let m = parse(XML.as_bytes()).unwrap();
        let mut c = BTreeMap::new();
        c.insert("textures".to_string(), vec!["2k".to_string()]);
        c.insert("Main/Patches".to_string(), vec!["Alpha Patch".to_string()]);
        let r = resolve(&m, &c, &none).unwrap();
        assert_eq!(r.choices.len(), 3);
        assert_eq!(r.choices[2].selected, vec!["Extra"]);
        assert!(r.files.iter().any(|f| f.source == "cond2k.ini"));
        assert!(r.files.iter().any(|f| f.source == "tex2k"));
    }

    #[test]
    fn bad_choices_are_all_reported() {
        let m = parse(XML.as_bytes()).unwrap();
        let mut c = BTreeMap::new();
        c.insert("Textures".to_string(), vec!["4K".to_string()]);
        c.insert("Nope".to_string(), vec!["x".to_string()]);
        let err = resolve(&m, &c, &none).unwrap_err().to_string();
        assert!(err.contains("no option \"4K\"") && err.contains("\"Nope\" matches no group"), "{err}");
    }

    #[test]
    fn installs_with_destinations_and_priority() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        for (p, body) in [
            ("core/Core.esm", "core"),
            ("tex2k/a.dds", "2k"),
            ("patches/alpha.esp", "alpha"),
            ("extra.txt", "extra"),
            ("cond2k.ini", "cond"),
        ] {
            let f = src.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, body).unwrap();
        }
        let m = parse(XML.as_bytes()).unwrap();
        let mut c = BTreeMap::new();
        c.insert("Textures".to_string(), vec!["2K".to_string()]);
        c.insert("Patches".to_string(), vec!["Alpha Patch".to_string()]);
        let r = resolve(&m, &c, &none).unwrap();
        let dest = t.path().join("mod");
        install(&r.files, &src, &dest).unwrap();
        assert!(dest.join("Core.esm").is_file());
        assert!(dest.join("textures/a.dds").is_file());
        assert!(dest.join("alpha.esp").is_file());
        assert!(dest.join("extra.txt").is_file());
        assert_eq!(std::fs::read_to_string(dest.join("config/cond.ini")).unwrap(), "cond");
    }

    #[test]
    fn handles_required_after_recommended_empty_or_not_usable_and_dot_destinations() {
        let xml = r#"<config>
          <moduleDependencies operator="Or"/>
          <requiredInstallFiles>
            <folder source="" destination=""/>
            <file source="sub/a.esp" destination="."/>
            <file source="sub/b.esp" destination="   "/>
          </requiredInstallFiles>
          <installSteps order="Explicit"><installStep name="S1"><optionalFileGroups order="Explicit">
            <group name="PickOne" type="SelectExactlyOne"><plugins order="Explicit">
              <plugin name="Rec"><description/><files/><typeDescriptor><type name="Recommended"/></typeDescriptor></plugin>
              <plugin name="Req"><description/><files/><typeDescriptor><type name="Required"/></typeDescriptor></plugin>
            </plugins></group>
            <group name="AllBad" type="SelectExactlyOne"><plugins order="Explicit">
              <plugin name="No"><description/><files/><typeDescriptor><type name="NotUsable"/></typeDescriptor></plugin>
            </plugins></group>
            <group name="Dup" type="SelectAny"><plugins>
              <plugin name="Opt"><description/><files/><typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
            </plugins></group>
          </optionalFileGroups></installStep>
          <installStep name="S2"><optionalFileGroups>
            <group name="Dup" type="SelectAny"><plugins>
              <plugin name="Opt"><description/><files/><typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
            </plugins></group>
          </optionalFileGroups></installStep></installSteps>
        </config>"#;
        let m = parse(xml.as_bytes()).unwrap();
        let res = resolve(&m, &BTreeMap::new(), &none).unwrap();
        assert_eq!(res.choices[0].selected, vec!["Req"]);
        assert!(res.choices[1].selected.is_empty());

        let mut dup = BTreeMap::new();
        dup.insert("Dup".into(), vec!["Opt".into()]);
        assert!(resolve(&m, &dup, &none).unwrap_err().to_string().contains("S1/Dup"));

        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        for p in ["fomod/ModuleConfig.xml", "root.txt", "sub/a.esp", "sub/b.esp"] {
            let f = src.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b"x").unwrap();
        }
        let dest = t.path().join("dest");
        install(&res.files, &src, &dest).unwrap();
        assert!(dest.join("root.txt").is_file());
        assert!(dest.join("a.esp").is_file());
        assert!(dest.join("b.esp").is_file());
        assert!(!dest.join("fomod").exists());
    }
}
