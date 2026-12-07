//! Nexus Mods client: v1 REST for mod info, files and download links,
//! v2 GraphQL for search (v1 has no search).
//!
//! Uses a personal API key. That is allowed for personal use without
//! approval; a public release with Nexus SSO needs an approved app
//! registration (see docs/DECISIONS.md). Direct download links require
//! Premium.

use crate::recipe::FileSel;
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

const API: &str = "https://api.nexusmods.com/v1";
const GRAPHQL: &str = "https://api.nexusmods.com/v2/graphql";

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct RateLimits {
    pub hourly_remaining: Option<u32>,
    pub daily_remaining: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct User {
    pub user_id: u64,
    pub name: String,
    #[serde(default)]
    pub is_premium: bool,
    #[serde(default)]
    pub is_supporter: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModInfo {
    pub mod_id: u64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub adult_content: bool,
    #[serde(default)]
    pub endorsement_count: Option<u64>,
    #[serde(default)]
    pub updated_timestamp: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct NexusFile {
    pub file_id: u64,
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
    /// Nexus sends this null for some old files; `category()` falls back to
    /// `category_id` then.
    #[serde(default)]
    pub category_name: Option<String>,
    #[serde(default)]
    pub category_id: Option<u32>,
    #[serde(default)]
    pub is_primary: bool,
    #[serde(default)]
    pub size_in_bytes: Option<u64>,
    #[serde(default)]
    pub size_kb: Option<u64>,
    pub file_name: String,
    #[serde(default)]
    pub uploaded_timestamp: u64,
    #[serde(default)]
    pub description: Option<String>,
}

impl NexusFile {
    /// The exact size, when Nexus sent a usable one. Some files report 0.
    pub fn exact_size(&self) -> Option<u64> {
        self.size_in_bytes.filter(|&s| s > 0)
    }

    /// Size for display: exact if known, else the rounded kilobyte figure.
    pub fn size_bytes(&self) -> Option<u64> {
        self.exact_size().or(self.size_kb.filter(|&k| k > 0).map(|k| k * 1024))
    }

    /// Upper-case category: the name if Nexus sent one, else mapped from the
    /// numeric id (1 MAIN, 2 UPDATE, 3 OPTIONAL, 4 OLD_VERSION, 5
    /// MISCELLANEOUS, 6 DELETED, 7 ARCHIVED), else "UNKNOWN".
    pub fn category(&self) -> String {
        if let Some(name) = self.category_name.as_deref().filter(|n| !n.is_empty()) {
            return name.to_ascii_uppercase();
        }
        match self.category_id {
            Some(1) => "MAIN",
            Some(2) => "UPDATE",
            Some(3) => "OPTIONAL",
            Some(4) => "OLD_VERSION",
            Some(5) => "MISCELLANEOUS",
            Some(6) => "DELETED",
            Some(7) => "ARCHIVED",
            _ => "UNKNOWN",
        }
        .to_string()
    }

    /// MAIN, UPDATE, OPTIONAL, MISCELLANEOUS are current; OLD_VERSION,
    /// ARCHIVED, DELETED and files Nexus gives no category are not.
    pub fn is_current(&self) -> bool {
        matches!(self.category().as_str(), "MAIN" | "UPDATE" | "OPTIONAL" | "MISCELLANEOUS")
    }

    pub fn is_main(&self) -> bool {
        self.category() == "MAIN"
    }
}

#[derive(Debug, Deserialize)]
struct FilesResponse {
    files: Vec<NexusFile>,
}

#[derive(Debug, Deserialize)]
struct DownloadLink {
    #[serde(rename = "URI")]
    uri: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SearchHit {
    #[serde(rename = "modId")]
    pub mod_id: u64,
    pub name: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub endorsements: Option<u64>,
    #[serde(default)]
    pub downloads: Option<u64>,
}

pub struct Nexus {
    agent: ureq::Agent,
    key: String,
    limits: Cell<RateLimits>,
}

fn header_u32(resp: &ureq::http::Response<ureq::Body>, name: &str) -> Option<u32> {
    resp.headers().get(name)?.to_str().ok()?.trim().parse().ok()
}

fn explain(err: ureq::Error, what: &str) -> anyhow::Error {
    match err {
        ureq::Error::StatusCode(401) => anyhow!("{what}: Nexus rejected the API key (401)"),
        ureq::Error::StatusCode(403) => anyhow!("{what}: forbidden (403); download links need Nexus Premium"),
        ureq::Error::StatusCode(404) => anyhow!("{what}: not found on Nexus (404)"),
        ureq::Error::StatusCode(429) => anyhow!("{what}: Nexus rate limit hit (429); wait an hour"),
        other => anyhow!("{what}: {other}"),
    }
}

impl Nexus {
    pub fn new(key: impl Into<String>) -> Nexus {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .max_redirects(0)
            .user_agent(format!("{}/{} (+https://github.com/tdotlab/pip)", crate::APP_NAME, crate::APP_VERSION))
            .build()
            .into();
        Nexus { agent, key: key.into(), limits: Cell::new(RateLimits::default()) }
    }

    pub fn from_config() -> Result<Nexus> {
        let (key, _) = crate::config::load_key()?;
        Ok(Nexus::new(key))
    }

    pub fn limits(&self) -> RateLimits {
        self.limits.get()
    }

    fn get_json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        let url = format!("{API}{path}");
        let mut resp = self
            .agent
            .get(&url)
            .header("apikey", &self.key)
            .header("Application-Name", crate::APP_NAME)
            .header("Application-Version", crate::APP_VERSION)
            .header("Accept", "application/json")
            .call()
            .map_err(|e| explain(e, path))?;
        self.limits.set(RateLimits {
            hourly_remaining: header_u32(&resp, "x-rl-hourly-remaining"),
            daily_remaining: header_u32(&resp, "x-rl-daily-remaining"),
        });
        resp.body_mut().read_json::<T>().with_context(|| format!("decoding {path}"))
    }

    pub fn validate(&self) -> Result<User> {
        self.get_json("/users/validate.json")
    }

    pub fn mod_info(&self, mod_id: u64) -> Result<ModInfo> {
        self.get_json(&format!("/games/{}/mods/{mod_id}.json", crate::GAME_DOMAIN))
    }

    pub fn mod_files(&self, mod_id: u64) -> Result<Vec<NexusFile>> {
        let r: FilesResponse = self.get_json(&format!("/games/{}/mods/{mod_id}/files.json", crate::GAME_DOMAIN))?;
        Ok(r.files)
    }

    pub fn download_url(&self, mod_id: u64, file_id: u64) -> Result<String> {
        let links: Vec<DownloadLink> =
            self.get_json(&format!("/games/{}/mods/{mod_id}/files/{file_id}/download_link.json", crate::GAME_DOMAIN))?;
        links
            .into_iter()
            .next()
            .map(|l| l.uri)
            .ok_or_else(|| anyhow!("Nexus returned no download link for mod {mod_id} file {file_id}"))
    }

    fn graphql(&self, query: &str, vars: serde_json::Value) -> Result<serde_json::Value> {
        let body = serde_json::json!({ "query": query, "variables": vars });
        let mut resp = self
            .agent
            .post(GRAPHQL)
            .header("apikey", &self.key)
            .header("Application-Name", crate::APP_NAME)
            .header("Application-Version", crate::APP_VERSION)
            .send_json(&body)
            .map_err(|e| explain(e, "GraphQL search"))?;
        let v: serde_json::Value = resp.body_mut().read_json()?;
        if let Some(errs) = v.get("errors").filter(|e| !e.is_null()) {
            bail!("Nexus GraphQL errors: {errs}");
        }
        v.get("data").cloned().ok_or_else(|| anyhow!("GraphQL response has no data"))
    }

    /// Search New Vegas mods by name. The v2 schema is not formally
    /// documented; if the richer query fails, a minimal one is tried.
    pub fn search(&self, term: &str, count: u32) -> Result<Vec<SearchHit>> {
        let fields_full = "modId name summary version endorsements downloads";
        let fields_min = "modId name";
        let mut last_err = None;
        for fields in [fields_full, fields_min] {
            let query = format!(
                "query PipSearch($game: String!, $term: String!, $count: Int!) {{ \
                   mods(filter: {{ gameDomainName: {{ value: $game, op: EQUALS }}, name: {{ value: $term, op: WILDCARD }} }}, \
                        sort: {{ endorsements: {{ direction: DESC }} }}, count: $count) {{ nodes {{ {fields} }} }} }}"
            );
            let vars = serde_json::json!({ "game": crate::GAME_DOMAIN, "term": term, "count": count });
            match self.graphql(&query, vars) {
                Ok(data) => return parse_search(&data),
                Err(e) => last_err = Some(e),
            }
        }
        Err(last_err.unwrap())
    }

    /// Stream `url` to `dest`. Writes to `dest.part` and renames when done.
    /// Checks the size against `expected` when Nexus told us one.
    pub fn download_to(
        &self,
        url: &str,
        dest: &Path,
        expected: Option<u64>,
        progress: &mut dyn FnMut(u64),
    ) -> Result<u64> {
        download(&plain_agent(), url, dest, expected, progress)
    }
}

const MAX_DOWNLOAD_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// Nexus puts the file name into download links as it is, spaces, `#`, `%`, etc.,
/// which `ureq` rejects or misparses as fragments/escapes. Encode unsafe bytes in
/// the path while keeping `?query` escapes intact.
fn encode_url(url: &str) -> String {
    let (head, query) = match url.split_once('?') {
        Some((h, q)) => (h, Some(q)),
        None => (url, None),
    };
    let mut out = String::with_capacity(url.len() + 16);
    let hb = head.as_bytes();
    let mut i = 0;
    while i < hb.len() {
        let b = hb[i];
        match b {
            0..=0x20 | b'"' | b'#' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}' | 0x7f.. => {
                out.push_str(&format!("%{b:02X}"));
            }
            b'%' => {
                let valid_hex = i + 2 < hb.len() && hb[i + 1].is_ascii_hexdigit() && hb[i + 2].is_ascii_hexdigit();
                if valid_hex {
                    out.push('%');
                } else {
                    out.push_str("%25");
                }
            }
            _ => out.push(b as char),
        }
        i += 1;
    }
    if let Some(q) = query {
        out.push('?');
        for b in q.bytes() {
            match b {
                0..=0x20 | b'"' | b'#' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}' | 0x7f.. => {
                    out.push_str(&format!("%{b:02X}"));
                }
                _ => out.push(b as char),
            }
        }
    }
    out
}

fn resolve_redirect(base: &str, location: &str) -> Result<String> {
    if location.starts_with("https://") || location.starts_with("http://") {
        return Ok(location.to_string());
    }
    let after_scheme = base.strip_prefix("https://").ok_or_else(|| anyhow!("invalid base URL: {base}"))?;
    let origin_end = after_scheme.find('/').map(|i| "https://".len() + i).unwrap_or(base.len());
    let origin = &base[..origin_end];
    if location.starts_with("//") {
        return Ok(format!("https:{location}"));
    }
    if location.starts_with('/') {
        return Ok(format!("{origin}{location}"));
    }
    let path_end = base.split(['?', '#']).next().unwrap_or(base).rfind('/').unwrap_or(origin_end);
    Ok(format!("{}/{location}", &base[..path_end]))
}

/// Plain download, also used for non-Nexus `url` sources.
pub fn download(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    expected: Option<u64>,
    progress: &mut dyn FnMut(u64),
) -> Result<u64> {
    let mut cur = url.to_string();
    let resp = {
        let mut hops = 0usize;
        loop {
            crate::recipe::validate_url(&cur)?;
            let encoded = encode_url(&cur);
            let mut r = agent.get(&encoded).call().map_err(|e| explain(e, "download"))?;
            let status = r.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                hops += 1;
                if hops > 5 {
                    bail!("too many redirects while downloading {url}");
                }
                let loc = r
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| anyhow!("redirect without Location header while downloading {cur}"))?;
                cur = resolve_redirect(&cur, loc)?;
                let _ = r.body_mut();
                continue;
            }
            if !(200..300).contains(&status) {
                bail!("download failed with HTTP {status}");
            }
            break r;
        }
    };
    let (_, body) = resp.into_parts();
    let mut reader = body.into_reader();
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let part = dest.with_extension(format!(
        "{}.part",
        dest.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default()
    ));
    let cap = expected.unwrap_or(MAX_DOWNLOAD_BYTES);
    let stream_res = (|| -> Result<u64> {
        let mut out = std::fs::File::create(&part).with_context(|| format!("creating {}", part.display()))?;
        let mut buf = vec![0u8; 1 << 16];
        let mut total = 0u64;
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > cap {
                if let Some(exp) = expected {
                    bail!("download size exceeded expected {exp} bytes for {}", dest.display());
                }
                bail!("download exceeded maximum allowed size ({MAX_DOWNLOAD_BYTES} bytes) for {}", dest.display());
            }
            out.write_all(&buf[..n])?;
            progress(total);
        }
        out.flush()?;
        drop(out);
        if let Some(exp) = expected {
            // Callers pass only exact byte sizes (Nexus `size_in_bytes`), never
            // the rounded `size_kb`.
            if exp != total {
                bail!("download size mismatch for {}: expected {exp} bytes, got {total}", dest.display());
            }
        }
        std::fs::rename(&part, dest)?;
        Ok(total)
    })();
    if stream_res.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    stream_res
}

pub fn plain_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_recv_body(Some(Duration::from_secs(1800)))
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent(format!("{}/{}", crate::APP_NAME, crate::APP_VERSION))
        .build()
        .into()
}

fn parse_search(data: &serde_json::Value) -> Result<Vec<SearchHit>> {
    let nodes = data.pointer("/mods/nodes").cloned().ok_or_else(|| anyhow!("search response has no mods.nodes"))?;
    Ok(serde_json::from_value(nodes)?)
}

/// Pick Nexus files for a recipe entry. Deterministic policy:
///
/// * an ID must exist (old versions allowed, since it was pinned on purpose);
/// * a name matches current files exactly (ignoring case), else as a
///   substring, and must match exactly one file;
/// * no selector means the primary MAIN file, else the only MAIN file;
///   several MAIN files with no selector is an error listing them.
pub fn select_files(files: &[NexusFile], sels: &[FileSel]) -> Result<Vec<NexusFile>> {
    let current: Vec<&NexusFile> = files.iter().filter(|f| f.is_current()).collect();
    if sels.is_empty() {
        let mains: Vec<&NexusFile> = current.iter().copied().filter(|f| f.is_main()).collect();
        if let Some(p) = mains.iter().find(|f| f.is_primary) {
            return Ok(vec![(*p).clone()]);
        }
        return match mains.len() {
            1 => Ok(vec![mains[0].clone()]),
            0 => bail!("no MAIN file; pick one with `files`:\n{}", list(&current)),
            _ => bail!("several MAIN files; pick with `files`:\n{}", list(&mains)),
        };
    }
    let mut out = Vec::new();
    for sel in sels {
        let f = match sel {
            FileSel::Id(id) => files
                .iter()
                .find(|f| f.file_id == *id)
                .ok_or_else(|| anyhow!("{sel} does not exist on this mod:\n{}", list(&current)))?,
            FileSel::Name(n) => {
                let exact: Vec<&&NexusFile> = current.iter().filter(|f| f.name.eq_ignore_ascii_case(n)).collect();
                let pool: Vec<&NexusFile> = if exact.is_empty() {
                    let needle = n.to_lowercase();
                    current.iter().copied().filter(|f| f.name.to_lowercase().contains(&needle)).collect()
                } else {
                    exact.into_iter().copied().collect()
                };
                match pool.len() {
                    1 => pool[0],
                    0 => bail!("no current file matches {sel}:\n{}", list(&current)),
                    _ => {
                        // Prefer MAIN over others when a name is shared.
                        let mains: Vec<&NexusFile> = pool.iter().copied().filter(|f| f.is_main()).collect();
                        if mains.len() == 1 {
                            mains[0]
                        } else {
                            bail!("{sel} matches several files; use a file ID:\n{}", list(&pool))
                        }
                    }
                }
            }
        };
        if out.iter().any(|o: &NexusFile| o.file_id == f.file_id) {
            bail!("{sel} selects file #{} twice", f.file_id);
        }
        out.push(f.clone());
    }
    Ok(out)
}

fn list(files: &[&NexusFile]) -> String {
    files
        .iter()
        .map(|f| format!("    #{} {} [{}] v{}", f.file_id, f.name, f.category(), f.version.as_deref().unwrap_or("?")))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> Vec<NexusFile> {
        serde_json::from_value::<FilesResponse>(serde_json::json!({
            "files": [
                {"file_id": 1, "name": "JIP LN NVSE Plugin", "category_name": "MAIN", "is_primary": false, "file_name": "jip-1.zip", "size_in_bytes": 10},
                {"file_id": 2, "name": "JIP LN Settings INI", "category_name": "MAIN", "file_name": "jip-ini.zip"},
                {"file_id": 3, "name": "JIP LN NVSE Plugin", "category_name": "OLD_VERSION", "file_name": "jip-0.zip"},
                {"file_id": 4, "name": "JIP LN NVSE Plugin - Hotfix", "category_name": "UPDATE", "file_name": "hf.zip"}
            ],
            "file_updates": []
        }))
        .unwrap()
        .files
    }

    #[test]
    fn exact_name_beats_substring_and_skips_old_versions() {
        let got = select_files(&files(), &[FileSel::Name("jip ln nvse plugin".into())]).unwrap();
        assert_eq!(got[0].file_id, 1);
    }

    #[test]
    fn null_category_falls_back_to_id() {
        let f: NexusFile = serde_json::from_value(serde_json::json!(
            {"file_id": 9, "name": "x", "file_name": "x.7z", "category_name": null, "category_id": 4}
        ))
        .unwrap();
        assert_eq!(f.category(), "OLD_VERSION");
        assert!(!f.is_current());
        let f: NexusFile =
            serde_json::from_value(serde_json::json!({"file_id": 9, "name": "x", "file_name": "x.7z"})).unwrap();
        assert_eq!(f.category(), "UNKNOWN");
        assert!(!f.is_current());
    }

    #[test]
    fn zero_byte_size_counts_as_unknown() {
        // Seen on a real file: size_in_bytes 0 for a 178 MB archive.
        let f: NexusFile = serde_json::from_value(
            serde_json::json!({"file_id": 9, "name": "x", "file_name": "x.7z", "size_in_bytes": 0, "size_kb": 5}),
        )
        .unwrap();
        assert_eq!(f.exact_size(), None);
        assert_eq!(f.size_bytes(), Some(5 * 1024));
    }

    #[test]
    fn substring_and_ids() {
        let got = select_files(&files(), &[FileSel::Name("settings".into()), FileSel::Id(3)]).unwrap();
        assert_eq!(got.iter().map(|f| f.file_id).collect::<Vec<_>>(), vec![2, 3]);
    }

    #[test]
    fn ambiguous_without_selector_lists_choices() {
        let err = select_files(&files(), &[]).unwrap_err().to_string();
        assert!(err.contains("several MAIN files") && err.contains("#2 JIP LN Settings INI"), "{err}");
    }

    #[test]
    fn primary_main_wins_without_selector() {
        let mut f = files();
        f[1].is_primary = true;
        assert_eq!(select_files(&f, &[]).unwrap()[0].file_id, 2);
    }

    #[test]
    fn ambiguous_substring_errors() {
        let err = select_files(&files(), &[FileSel::Name("JIP".into())]).unwrap_err().to_string();
        assert!(err.contains("matches several"), "{err}");
    }

    #[test]
    fn download_links_with_spaces_hashes_and_percent_become_valid_urls() {
        let raw = "https://cdn.example/130/58277/Patch #1 100% [x] é-1.7z?md5=a%2Bb&expires=1";
        let url = encode_url(raw);
        assert_eq!(url, "https://cdn.example/130/58277/Patch%20%231%20100%25%20[x]%20%C3%A9-1.7z?md5=a%2Bb&expires=1");
        assert!(url.parse::<ureq::http::Uri>().is_ok(), "{url}");
    }

    #[test]
    fn parses_search_nodes() {
        let data =
            serde_json::json!({"mods": {"nodes": [{"modId": 58277, "name": "JIP LN NVSE Plugin", "endorsements": 9}]}});
        let hits = parse_search(&data).unwrap();
        assert_eq!(hits[0].mod_id, 58277);
    }
}
