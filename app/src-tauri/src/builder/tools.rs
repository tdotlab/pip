//! What Builder can do, and nothing else. Each tool is a typed call into
//! pip-core. The only file Builder can change is the open pack's recipe, and
//! an edit is saved only if the recipe still reads and validates afterwards.
//! Everything else is read-only: Nexus lookups through the person's login,
//! MO2's state, archives already in MO2's downloads folder, and pages from a
//! short list of sites.

use anyhow::{Context, Result, anyhow, bail};
use pip_core::mo2::{self, Instance};
use pip_core::nexus::Nexus;
use pip_core::recipe::Recipe;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Longest tool output sent to the model.
const MAX_OUTPUT: usize = 30_000;

/// Sites `fetch_page` may read: the mod host, the guide, and GitHub.
const EXACT_SITES: &[&str] = &[
    "nexusmods.com",
    "www.nexusmods.com",
    "vivanewvegas.moddinglinked.com",
    "moddinglinked.com",
    "github.com",
    "raw.githubusercontent.com",
];

/// Where Builder works for one turn.
pub struct Workspace {
    pub recipe: PathBuf,
    /// The MO2 instance and profile Pip uses, if one is set up.
    pub instance: Option<Instance>,
    pub profile: Option<String>,
}

pub struct Outcome {
    /// What goes back to the model.
    pub output: String,
    /// One line for the window.
    pub label: String,
    pub ok: bool,
    /// The recipe was written.
    pub edited: bool,
}

fn function(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "function",
        "name": name,
        "description": description,
        "strict": false,
        "parameters": {"type": "object", "properties": properties, "required": required, "additionalProperties": false},
    })
}

/// The tool definitions sent with every request.
pub fn definitions() -> Vec<Value> {
    vec![
        function("read_recipe", "Read the open pack's recipe (TOML).", json!({}), &[]),
        function(
            "edit_recipe",
            "Replace one exact piece of the recipe with new text. old_text must appear exactly once; include \
             enough surrounding lines to make it unique. The result must still be a valid recipe or nothing is saved.",
            json!({
                "old_text": {"type": "string", "description": "Text to replace, copied exactly from read_recipe."},
                "new_text": {"type": "string", "description": "What to put in its place."},
            }),
            &["old_text", "new_text"],
        ),
        function(
            "write_recipe",
            "Replace the whole recipe. Use for large reorganisations; prefer edit_recipe for small changes. \
             The text must be a valid recipe or nothing is saved.",
            json!({"text": {"type": "string", "description": "The complete new recipe."}}),
            &["text"],
        ),
        function(
            "search_nexus",
            "Search Fallout: New Vegas mods on Nexus Mods by name or keywords.",
            json!({
                "query": {"type": "string"},
                "count": {"type": "integer", "description": "How many results, 1 to 20. Default 10."},
            }),
            &["query"],
        ),
        function(
            "mod_info",
            "A Nexus mod's details (name, author, version, availability) and its current files with names, \
             categories and sizes. Use before adding any mod.",
            json!({"mod_id": {"type": "integer"}}),
            &["mod_id"],
        ),
        function(
            "check_setup",
            "Check the MO2 profile Pip uses: missing or inactive masters, plugin order, xNVSE.",
            json!({}),
            &[],
        ),
        function("list_downloads", "List the archives in MO2's downloads folder.", json!({}), &[]),
        function(
            "installer_options",
            "Show the FOMOD installer steps, groups and options of an archive in MO2's downloads folder.",
            json!({"file": {"type": "string", "description": "The archive's file name, as list_downloads shows it."}}),
            &["file"],
        ),
        function(
            "fetch_page",
            "Read a web page as text. Only https pages on nexusmods.com, vivanewvegas.moddinglinked.com, \
             github.com and raw.githubusercontent.com.",
            json!({"url": {"type": "string"}}),
            &["url"],
        ),
    ]
}

/// Whether a tool changes the recipe.
pub fn edits(name: &str) -> bool {
    matches!(name, "edit_recipe" | "write_recipe")
}

/// Run one tool call. Failures go back to the model as text so it can recover.
pub fn run(ws: &Workspace, name: &str, arguments: &str) -> Outcome {
    let args: Value = serde_json::from_str(arguments).unwrap_or_else(|_| json!({}));
    let str_arg = |k: &str| args[k].as_str().unwrap_or("").to_string();
    let result: Result<(String, String, bool)> = (|| {
        Ok(match name {
            "read_recipe" => (read(&ws.recipe)?, "Read the recipe".into(), false),
            "edit_recipe" => {
                let note = edit(&ws.recipe, &str_arg("old_text"), &str_arg("new_text"))?;
                (note, "Edited the recipe".into(), true)
            }
            "write_recipe" => {
                let note = write(&ws.recipe, &str_arg("text"))?;
                (note, "Rewrote the recipe".into(), true)
            }
            "search_nexus" => {
                let query = str_arg("query");
                let count = args["count"].as_u64().unwrap_or(10).clamp(1, 20) as u32;
                let hits = nexus()?.search(&query, count)?;
                let label = format!("Searched Nexus for \"{query}\" ({} found)", hits.len());
                (serde_json::to_string(&hits)?, label, false)
            }
            "mod_info" => {
                let id = args["mod_id"].as_u64().ok_or_else(|| anyhow!("mod_id must be a number"))?;
                let n = nexus()?;
                let info = n.mod_info(id)?;
                let files: Vec<Value> = n
                    .mod_files(id)?
                    .iter()
                    .filter(|f| f.is_current())
                    .map(|f| {
                        json!({
                            "file_id": f.file_id, "name": f.name, "version": f.version,
                            "category": f.category(), "primary": f.is_primary,
                            "size_bytes": f.size_bytes(), "file_name": f.file_name,
                            "description": f.description.as_deref().map(|d| short(d, 300)),
                        })
                    })
                    .collect();
                let label = format!("Looked up {} ({id})", info.name.as_deref().unwrap_or("a mod"));
                (json!({"mod": info, "files": files}).to_string(), label, false)
            }
            "check_setup" => {
                let inst = instance(ws)?;
                let report = pip_core::apply::health(inst, ws.profile.as_deref())?;
                (serde_json::to_string(&report)?, "Checked the MO2 setup".into(), false)
            }
            "list_downloads" => (list_downloads(instance(ws)?)?, "Listed MO2's downloads".into(), false),
            "installer_options" => {
                let file = str_arg("file");
                let out = installer_options(instance(ws)?, &file)?;
                (out, format!("Read the installer in {file}"), false)
            }
            "fetch_page" => {
                let url = str_arg("url");
                let text = fetch_page(&url)?;
                (text, format!("Read {}", url.trim_start_matches("https://")), false)
            }
            other => bail!("there is no tool named {other}"),
        })
    })();
    match result {
        Ok((output, label, edited)) => Outcome { output: cap(output), label, ok: true, edited },
        Err(e) => Outcome {
            output: format!("Error: {e:#}"),
            label: format!("{}: failed", label_for_failure(name)),
            ok: false,
            edited: false,
        },
    }
}

fn label_for_failure(name: &str) -> &'static str {
    match name {
        "read_recipe" => "Read the recipe",
        "edit_recipe" | "write_recipe" => "Edit the recipe",
        "search_nexus" => "Nexus search",
        "mod_info" => "Nexus lookup",
        "check_setup" => "Setup check",
        "list_downloads" => "Downloads list",
        "installer_options" => "Installer",
        "fetch_page" => "Page",
        _ => "Tool",
    }
}

fn cap(mut s: String) -> String {
    if s.len() > MAX_OUTPUT {
        let mut end = MAX_OUTPUT;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s.push_str("\n[truncated]");
    }
    s
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n).collect::<String>() + "..." }
}

fn nexus() -> Result<Nexus> {
    Nexus::from_config().context("no Nexus login (connect MO2 to Nexus, or set a key in Pip)")
}

fn instance(ws: &Workspace) -> Result<&Instance> {
    ws.instance.as_ref().ok_or_else(|| anyhow!("Pip has no MO2 instance set up yet; the person picks one in the app"))
}

// --- The recipe ------------------------------------------------------------------

fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("reading the recipe {}", path.display()))
}

/// Parse and validate; the warnings are returned for the model to read.
fn check(text: &str) -> Result<Vec<String>> {
    let r = Recipe::parse(text).context("the new recipe is not valid TOML for a recipe; nothing was saved")?;
    r.validate().context("the new recipe has problems; nothing was saved")
}

fn save(path: &Path, text: &str) -> Result<String> {
    let warnings = check(text)?;
    mo2::write_atomic(path, text)?;
    Ok(if warnings.is_empty() {
        "Saved. The recipe validates.".into()
    } else {
        format!("Saved. Warnings:\n- {}", warnings.join("\n- "))
    })
}

fn edit(path: &Path, old: &str, new: &str) -> Result<String> {
    if old.is_empty() {
        bail!("old_text is empty");
    }
    let text = read(path)?;
    match text.matches(old).count() {
        0 => bail!("old_text was not found in the recipe; read it again and copy the text exactly"),
        1 => save(path, &text.replacen(old, new, 1)),
        n => bail!("old_text appears {n} times; include more surrounding text so it is unique"),
    }
}

fn write(path: &Path, text: &str) -> Result<String> {
    if text.trim().is_empty() {
        bail!("the new recipe is empty");
    }
    save(path, text)
}

// --- MO2's downloads ---------------------------------------------------------------

fn list_downloads(inst: &Instance) -> Result<String> {
    let mut files: Vec<(String, u64)> = std::fs::read_dir(&inst.downloads_dir)
        .with_context(|| format!("reading {}", inst.downloads_dir.display()))?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let lower = name.to_ascii_lowercase();
            [".7z", ".zip", ".rar"]
                .iter()
                .any(|x| lower.ends_with(x))
                .then(|| (name, e.metadata().map(|m| m.len()).unwrap_or(0)))
        })
        .collect();
    files.sort();
    let shown: Vec<Value> = files.iter().take(400).map(|(n, s)| json!({"file": n, "size_bytes": s})).collect();
    Ok(json!({"count": files.len(), "files": shown}).to_string())
}

/// An archive by bare file name, only from the downloads folder.
fn download(inst: &Instance, file: &str) -> Result<PathBuf> {
    if file.is_empty() || file.contains(['/', '\\', ':']) || file == "." || file == ".." {
        bail!("give the archive's file name only, as list_downloads shows it");
    }
    let path = inst.downloads_dir.join(file);
    if !path.is_file() {
        bail!("{file} is not in MO2's downloads folder");
    }
    Ok(path)
}

fn installer_options(inst: &Instance, file: &str) -> Result<String> {
    use pip_core::archive::FomodProbe;
    use pip_core::layout::{self, Layout};
    let archive = download(inst, file)?;
    match pip_core::archive::read_fomod_config(&archive, None)? {
        FomodProbe::Xml(bytes) => {
            return Ok(serde_json::to_string(&pip_core::fomod::parse(&bytes)?)?);
        }
        FomodProbe::Plain => {
            return Ok("No FOMOD installer; it installs as a plain mod.".into());
        }
        FomodProbe::ScriptInstaller(script) => {
            bail!("this archive uses a C# script installer ({script}), which pipmod cannot run");
        }
        FomodProbe::NeedsFullExtract => {}
    }
    let mut n = 0u64;
    let dir = loop {
        let candidate = std::env::temp_dir().join(format!(
            "pip-builder-fomod-{}-{}-{n}",
            std::process::id(),
            pip_core::paths::timestamp()
        ));
        match std::fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e.into()),
        }
    };
    let result = (|| -> Result<String> {
        pip_core::archive::extract(&archive, &dir)?;
        match layout::detect(&dir, None)?.0 {
            Layout::Fomod { config, .. } => Ok(serde_json::to_string(&pip_core::fomod::load(&config)?)?),
            Layout::Data { .. } => Ok("No FOMOD installer; it installs as a plain mod.".into()),
        }
    })();
    pip_core::paths::remove_dir_all_force(&dir).ok();
    result
}

// --- Web pages -----------------------------------------------------------------------

fn allowed(url: &str) -> Result<()> {
    let rest = url.strip_prefix("https://").ok_or_else(|| anyhow!("only https pages can be read"))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").to_ascii_lowercase();
    if host.contains(['@', ':']) {
        bail!("that address is not allowed");
    }
    if EXACT_SITES.iter().any(|s| host == *s) || host.ends_with(".nexusmods.com") {
        Ok(())
    } else {
        bail!("{host} is not one of the sites Builder may read (Nexus Mods, the Viva New Vegas guide, GitHub)")
    }
}

fn fetch_page(url: &str) -> Result<String> {
    allowed(url)?;
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .max_redirects(0)
        .user_agent(format!("{}/{}", pip_core::APP_NAME, pip_core::APP_VERSION))
        .build();
    let agent = pip_core::nexus::public_only_agent(config);
    let mut resp = agent.get(url).call()?;
    let status = resp.status().as_u16();
    if (300..400).contains(&status) {
        let to = resp.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or("");
        return Ok(format!("The page redirects to {to}. Fetch that address if it is on an allowed site."));
    }
    if !(200..300).contains(&status) {
        bail!("HTTP {status} from {url}");
    }
    let body = resp.body_mut().with_config().limit(5 * 1024 * 1024).read_to_string()?;
    let is_html = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|c| c.contains("html"));
    Ok(if is_html { html_text(&body) } else { body })
}

/// Readable text from HTML: no scripts, styles or tags, entities decoded,
/// whitespace squeezed, links kept as "text (url)".
pub fn html_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len() / 3);
    let mut i = 0;
    let b = html.as_bytes();
    while i < b.len() {
        if b[i] != b'<' {
            let next = html[i..].find('<').map_or(html.len(), |n| i + n);
            out.push_str(&html[i..next]);
            i = next;
            continue;
        }
        let end = html[i..].find('>').map_or(html.len(), |n| i + n + 1);
        let tag = &lower[i..end];
        let skip_to = ["script", "style", "noscript", "svg"].iter().find_map(|t| {
            (tag.starts_with(&format!("<{t}")) && !tag.ends_with("/>"))
                .then(|| lower[end..].find(&format!("</{t}")).map_or(html.len(), |n| end + n))
        });
        if let Some(to) = skip_to {
            i = to;
            continue;
        }
        if tag.starts_with("<a ")
            && let Some(href) = attr(&html[i..end], "href").filter(|h| h.starts_with("http"))
        {
            out.push_str(&format!(" ({href}) "));
        }
        let block = ["<p", "<br", "<div", "<li", "<tr", "<h1", "<h2", "<h3", "<h4", "</p", "</div", "</li", "</tr"];
        out.push(if block.iter().any(|t| tag.starts_with(t)) { '\n' } else { ' ' });
        i = end;
    }
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#039;", "'")
        .replace("&amp;", "&");
    let mut lines = vec![];
    for line in decoded.lines() {
        let squeezed = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !squeezed.is_empty() {
            lines.push(squeezed);
        }
    }
    lines.join("\n")
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let at = lower.find(&format!("{name}="))? + name.len() + 1;
    let rest = &tag[at..];
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        rest[1..].split(quote).next().map(str::to_string)
    } else {
        rest.split([' ', '>']).next().map(str::to_string)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECIPE: &str =
        "[pack]\nname = \"Test\"\n\n[[mod]]\nname = \"A\"\nnexus = 1\n\n[[mod]]\nname = \"B\"\nnexus = 2\n";

    fn ws(dir: &Path) -> Workspace {
        let recipe = dir.join("test.toml");
        std::fs::write(&recipe, RECIPE).unwrap();
        Workspace { recipe, instance: None, profile: None }
    }

    #[test]
    fn edits_are_exact_unique_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let w = ws(dir.path());
        let r = run(&w, "edit_recipe", &json!({"old_text": "nexus = 1", "new_text": "nexus = 11"}).to_string());
        assert!(r.ok && r.edited, "{}", r.output);
        assert!(read(&w.recipe).unwrap().contains("nexus = 11"));

        let r = run(&w, "edit_recipe", &json!({"old_text": "[[mod]]", "new_text": "x"}).to_string());
        assert!(!r.ok && r.output.contains("2 times"));
        let r = run(&w, "edit_recipe", &json!({"old_text": "nope", "new_text": "x"}).to_string());
        assert!(!r.ok && r.output.contains("not found"));

        // Breaking the TOML is refused and the file is untouched.
        let before = read(&w.recipe).unwrap();
        let r = run(&w, "edit_recipe", &json!({"old_text": "name = \"B\"", "new_text": "name = "}).to_string());
        assert!(!r.ok && !r.edited);
        assert_eq!(read(&w.recipe).unwrap(), before);
        let r = run(&w, "write_recipe", &json!({"text": "[pack]\nname = \"\"\n"}).to_string());
        assert!(!r.ok, "an empty pack name does not validate");
        assert_eq!(read(&w.recipe).unwrap(), before);

        let r = run(&w, "write_recipe", &json!({"text": "[pack]\nname = \"New\"\n"}).to_string());
        assert!(r.ok && r.edited);
        assert_eq!(read(&w.recipe).unwrap(), "[pack]\nname = \"New\"\n");
    }

    #[test]
    fn unknown_tools_and_missing_setup_fail_softly() {
        let dir = tempfile::tempdir().unwrap();
        let w = ws(dir.path());
        assert!(run(&w, "shell", "{}").output.contains("no tool named shell"));
        let r = run(&w, "check_setup", "{}");
        assert!(!r.ok && r.output.contains("no MO2 instance"));
    }

    #[test]
    fn only_the_listed_sites_can_be_read() {
        assert!(allowed("https://www.nexusmods.com/newvegas/mods/66537").is_ok());
        assert!(allowed("https://vivanewvegas.moddinglinked.com/utilities.html").is_ok());
        assert!(allowed("https://raw.githubusercontent.com/a/b/main/README.md").is_ok());
        assert!(allowed("https://gist.github.com/evil").is_err());
        assert!(allowed("http://www.nexusmods.com/").is_err());
        assert!(allowed("https://evilnexusmods.com/").is_err());
        assert!(allowed("https://nexusmods.com.evil.net/").is_err());
        assert!(allowed("https://user@github.com/").is_err());
        assert!(allowed("https://127.0.0.1/").is_err());
    }

    #[test]
    fn archives_come_only_from_the_downloads_folder() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        std::fs::write(downloads.join("a.7z"), b"x").unwrap();
        std::fs::write(dir.path().join("secret.7z"), b"x").unwrap();
        let inst = Instance {
            ini_path: dir.path().join("ModOrganizer.ini"),
            game_name: None,
            game_path: None,
            selected_profile: None,
            base_dir: dir.path().into(),
            mods_dir: dir.path().join("mods"),
            downloads_dir: downloads,
            profiles_dir: dir.path().join("profiles"),
            overwrite_dir: dir.path().join("overwrite"),
        };
        assert!(download(&inst, "a.7z").is_ok());
        for bad in ["../secret.7z", "..\\secret.7z", "C:secret.7z", "", "..", "missing.7z"] {
            assert!(download(&inst, bad).is_err(), "{bad}");
        }
        assert!(list_downloads(&inst).unwrap().contains("a.7z"));
    }

    #[test]
    fn pages_become_text() {
        let html = "<html><head><style>x{}</style><script>alert(1)</script></head><body>\
            <h1>Title</h1><p>One &amp; two</p><a href=\"https://www.nexusmods.com/x\">link</a></body></html>";
        let t = html_text(html);
        assert!(t.contains("Title") && t.contains("One & two") && t.contains("(https://www.nexusmods.com/x)"));
        assert!(!t.contains("alert") && !t.contains("x{}"));
    }
}
