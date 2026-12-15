//! Archive extraction. `.zip` is handled natively; everything else (`.7z`,
//! `.rar`, ...) goes through an external 7-Zip, because most New Vegas mods
//! ship as 7z and nobody should reimplement LZMA2 + RAR for this.
//!
//! 7-Zip lookup order: `PIP_SEVENZIP`, next to the running executable,
//! `PATH`, then the default install folder. Standalone `7za.exe` cannot
//! open RAR; the full `7z.exe` can.

use anyhow::{Context, Result, anyhow, bail};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

const NAMES: &[&str] = &["7z.exe", "7za.exe", "7zz.exe", "7z", "7zz", "7za"];
const MAX_ARCHIVE_ENTRIES: usize = 100_000;
const MAX_EXTRACT_BYTES: u64 = 16 * 1024 * 1024 * 1024;
const MAX_FOMOD_XML_BYTES: u64 = 10 * 1024 * 1024;
const MAX_7Z_LIST_BYTES: usize = 32 * 1024 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;
const SEVENZIP_PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const SEVENZIP_EXTRACT_TIMEOUT: Duration = Duration::from_secs(600);

/// Result of inspecting an archive for a FOMOD installer without full disk extraction.
#[derive(Debug)]
pub enum FomodProbe {
    Xml(Vec<u8>),
    ScriptInstaller(String),
    Plain,
    NeedsFullExtract,
}

pub fn find_7z() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("PIP_SEVENZIP") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        for n in NAMES {
            let p = dir.join(n);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for n in NAMES {
                let p = dir.join(n);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    for p in [r"C:\Program Files\7-Zip\7z.exe", r"C:\Program Files (x86)\7-Zip\7z.exe"] {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn is_zip(path: &Path) -> bool {
    let mut magic = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .map(|_| magic == *b"PK\x03\x04")
        .unwrap_or(false)
}

fn sanitize_extracted(dest: &Path) -> Result<()> {
    for entry in walkdir::WalkDir::new(dest).follow_links(false) {
        let entry = entry.with_context(|| format!("inspecting extracted files in {}", dest.display()))?;
        if entry.path() == dest {
            continue;
        }
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.file_type().is_symlink() {
            bail!("archive contains a symlink ({}), which Pip refuses", entry.path().display());
        }
        crate::paths::clear_readonly(entry.path());
        if let Some(name) = entry.path().file_name() {
            crate::paths::check_single_name(&name.to_string_lossy(), "extracted file name")?;
        }
    }
    Ok(())
}

fn extract_zip_safe(archive: &Path, dest: &Path) -> Result<()> {
    let f = std::fs::File::open(archive)?;
    let mut z = zip::ZipArchive::new(f).with_context(|| format!("opening {}", archive.display()))?;
    if z.len() > MAX_ARCHIVE_ENTRIES {
        bail!("archive {} has too many entries ({} > {MAX_ARCHIVE_ENTRIES})", archive.display(), z.len());
    }
    let mut total_written: u64 = 0;
    for i in 0..z.len() {
        let mut entry = z.by_index(i).with_context(|| format!("reading entry #{i} in {}", archive.display()))?;
        let raw_name = entry.name()?.replace('\\', "/");
        if entry.is_symlink() || entry.unix_mode().is_some_and(|m| (m & 0o170000) == 0o120000) {
            bail!("archive {} contains a symlink entry ({}), which Pip refuses", archive.display(), raw_name);
        }
        crate::paths::check_relative(&raw_name)?;
        let comps = crate::paths::components(&raw_name);
        if comps.is_empty() {
            continue;
        }
        let mut out_path = dest.to_path_buf();
        for c in &comps {
            out_path.push(c);
        }
        if entry.is_dir() || raw_name.ends_with('/') {
            std::fs::create_dir_all(&out_path)?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let remaining = MAX_EXTRACT_BYTES.saturating_sub(total_written);
        let mut limited = (&mut entry).take(remaining + 1);
        let mut out = std::fs::File::create(&out_path)
            .with_context(|| format!("creating extracted file {}", out_path.display()))?;
        let copied = std::io::copy(&mut limited, &mut out)?;
        total_written = total_written.saturating_add(copied);
        if total_written > MAX_EXTRACT_BYTES {
            bail!("archive {} exceeds the {MAX_EXTRACT_BYTES}-byte extraction limit", archive.display());
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct SevenZipEntry {
    path: String,
    is_dir: bool,
    is_symlink: bool,
    size: u64,
}

fn attrs_indicate_symlink(attrs: &str) -> bool {
    let mut parts = attrs.split_whitespace();
    if let Some(win) = parts.next() {
        let win_flags = win.split('_').next().unwrap_or(win);
        if win_flags.contains('L') {
            return true;
        }
        if win.len() >= 10 && win.starts_with('l') {
            return true;
        }
    }
    for tok in parts {
        if tok.len() >= 10 && tok.starts_with('l') {
            return true;
        }
    }
    false
}

fn parse_7z_listing(list_text: &str) -> Result<Vec<SevenZipEntry>> {
    let mut entries = Vec::new();
    let mut cur_path: Option<String> = None;
    let mut is_dir = false;
    let mut is_symlink = false;
    let mut size: Option<u64> = None;

    let flush = |entries: &mut Vec<SevenZipEntry>,
                 cur_path: &mut Option<String>,
                 is_dir: &mut bool,
                 is_symlink: &mut bool,
                 size: &mut Option<u64>|
     -> Result<()> {
        if let Some(path) = cur_path.take() {
            if !*is_dir && !*is_symlink && size.is_none() {
                bail!("archive entry {path} has a missing or empty size");
            }
            entries.push(SevenZipEntry { path, is_dir: *is_dir, is_symlink: *is_symlink, size: size.unwrap_or(0) });
        }
        *is_dir = false;
        *is_symlink = false;
        *size = None;
        Ok(())
    };

    for line in list_text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            flush(&mut entries, &mut cur_path, &mut is_dir, &mut is_symlink, &mut size)?;
            continue;
        }
        if let Some(p) = line.strip_prefix("Path = ") {
            cur_path = Some(p.to_string());
        } else if let Some(s) = line.strip_prefix("Size = ") {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                size = None;
            } else {
                size = Some(trimmed.parse::<u64>().with_context(|| format!("invalid 7-Zip entry size {trimmed:?}"))?);
            }
        } else if let Some(attrs) = line.strip_prefix("Attributes = ") {
            if attrs.starts_with('D') {
                is_dir = true;
            }
            if attrs_indicate_symlink(attrs) {
                is_symlink = true;
            }
        } else if line == "Folder = +" {
            is_dir = true;
        } else if let Some(mode) = line.strip_prefix("Mode = ") {
            if mode.trim().starts_with('l') {
                is_symlink = true;
            }
        } else if let Some(link) = line.strip_prefix("Symbolic Link = ").or_else(|| line.strip_prefix("Hard Link = "))
            && !link.trim().is_empty()
        {
            is_symlink = true;
        }
    }
    flush(&mut entries, &mut cur_path, &mut is_dir, &mut is_symlink, &mut size)?;
    Ok(entries)
}

fn validate_7z_listing(list_text: &str, max_entries: usize, max_bytes: u64) -> Result<Vec<SevenZipEntry>> {
    let entries = parse_7z_listing(list_text)?;
    if entries.len() > max_entries {
        bail!("archive has too many entries ({} > {max_entries})", entries.len());
    }
    let mut total_bytes: u64 = 0;
    for e in &entries {
        if e.is_symlink {
            bail!("archive contains a symlink entry ({}), which Pip refuses", e.path);
        }
        crate::paths::check_relative(&e.path)?;
        total_bytes = total_bytes.saturating_add(e.size);
        if total_bytes > max_bytes {
            bail!("archive exceeds the {max_bytes}-byte extraction limit");
        }
    }
    Ok(entries)
}

fn is_safe_7z_cli_target(target: &str) -> bool {
    !target.is_empty() && !target.starts_with(['@', '-']) && crate::paths::check_relative(target).is_ok()
}

/// Extract `archive` into `dest`, which is created (and must be empty or
/// missing so stale files never leak into an install).
pub fn extract(archive: &Path, dest: &Path) -> Result<()> {
    if dest.exists() {
        crate::paths::remove_dir_all_force(dest).with_context(|| format!("clearing {}", dest.display()))?;
    }
    std::fs::create_dir_all(dest)?;
    let res = (|| -> Result<()> {
        if is_zip(archive) {
            extract_zip_safe(archive, dest).with_context(|| format!("extracting {}", archive.display()))
        } else {
            let Some(sz) = find_7z() else {
                bail!(
                    "{} is not a zip, and 7-Zip was not found; install 7-Zip or set PIP_SEVENZIP to 7z.exe",
                    archive.display()
                );
            };
            let list_bytes = read_7z_output_capped(
                &sz,
                &[
                    std::ffi::OsStr::new("l"),
                    std::ffi::OsStr::new("-slt"),
                    std::ffi::OsStr::new("-ba"),
                    std::ffi::OsStr::new("--"),
                    archive.as_os_str(),
                ],
                MAX_7Z_LIST_BYTES,
                SEVENZIP_PROBE_TIMEOUT,
            )?;
            let list_text = String::from_utf8_lossy(&list_bytes);
            validate_7z_listing(&list_text, MAX_ARCHIVE_ENTRIES, MAX_EXTRACT_BYTES)
                .with_context(|| format!("inspecting {}", archive.display()))?;
            let out_arg = format!("-o{}", dest.display());
            read_7z_output_capped(
                &sz,
                &[
                    std::ffi::OsStr::new("x"),
                    std::ffi::OsStr::new("-y"),
                    std::ffi::OsStr::new("-bso0"),
                    std::ffi::OsStr::new("-bsp0"),
                    std::ffi::OsStr::new("-sns-"),
                    std::ffi::OsStr::new(&out_arg),
                    std::ffi::OsStr::new("--"),
                    archive.as_os_str(),
                ],
                1024 * 1024,
                SEVENZIP_EXTRACT_TIMEOUT,
            )
            .with_context(|| format!("extracting {}", archive.display()))?;
            sanitize_extracted(dest)
        }
    })();
    if let Err(err) = res {
        if let Err(cleanup_err) = crate::paths::remove_dir_all_force(dest) {
            return Err(err.context(format!("also failed to clean up {}: {cleanup_err:#}", dest.display())));
        }
        return Err(err);
    }
    Ok(())
}

fn ext_lower(name: &str) -> String {
    Path::new(name).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

fn entries_under(all: &[&str], prefix: &[String]) -> (Vec<String>, Vec<String>) {
    let mut child_dirs: Vec<String> = Vec::new();
    let mut child_files: Vec<String> = Vec::new();
    for raw in all {
        let comps = crate::paths::components(raw);
        if comps.len() <= prefix.len()
            || !comps[..prefix.len()].iter().zip(prefix).all(|(a, b)| a.eq_ignore_ascii_case(b))
        {
            continue;
        }
        let next = comps[prefix.len()];
        if comps.len() == prefix.len() + 1 {
            if !child_files.iter().any(|f| f.eq_ignore_ascii_case(next)) {
                child_files.push(next.to_string());
            }
        } else if !child_dirs.iter().any(|d| d.eq_ignore_ascii_case(next)) {
            child_dirs.push(next.to_string());
        }
    }
    (child_dirs, child_files)
}

fn looks_like_data_entries(dirs: &[String], files: &[String]) -> bool {
    files.iter().any(|f| crate::layout::DATA_EXTS.contains(&ext_lower(f).as_str()))
        || dirs.iter().any(|d| crate::layout::DATA_DIRS.contains(&d.to_ascii_lowercase().as_str()))
}

fn has_root_game_payload_entries(dirs: &[String], files: &[String]) -> bool {
    files.iter().any(|f| crate::layout::DATA_EXTS.contains(&ext_lower(f).as_str()))
        || dirs.iter().any(|d| matches!(d.to_ascii_lowercase().as_str(), "meshes" | "textures" | "nvse"))
}

fn find_fomod_entry<'a, I>(entries: I, subdir: Option<&str>) -> Result<Option<(bool, String)>>
where
    I: IntoIterator<Item = &'a str>,
{
    let all: Vec<&str> = entries.into_iter().map(|s| s.trim_matches(['/', '\\'])).filter(|s| !s.is_empty()).collect();
    let forced_folder = subdir.is_some();
    let mut prefix: Vec<String> = match subdir {
        Some(sub) => {
            crate::paths::check_relative(sub)?;
            if sub.to_ascii_lowercase().ends_with(".fomod") {
                return Err(anyhow!("__NEEDS_FULL__"));
            }
            crate::paths::components(sub).into_iter().map(|s| s.to_ascii_lowercase()).collect()
        }
        None => Vec::new(),
    };
    let has_fomod_pkg = all.iter().any(|p| {
        let comps = crate::paths::components(p);
        comps.len() > prefix.len()
            && comps[..prefix.len()].iter().zip(&prefix).all(|(a, b)| a.eq_ignore_ascii_case(b))
            && p.to_ascii_lowercase().ends_with(".fomod")
    });
    if has_fomod_pkg {
        // Contains a FOMM .fomod sub-archive; caller must extract to unpack it.
        return Err(anyhow!("__NEEDS_FULL__"));
    }
    for _ in 0..8 {
        if let Some((is_xml, found)) = match_fomod_under(&all, &prefix)
            && (is_xml || !forced_folder)
        {
            return Ok(Some((is_xml, found)));
        }
        let (child_dirs, child_files) = entries_under(&all, &prefix);
        if child_dirs.iter().any(|d| d.eq_ignore_ascii_case("data"))
            && !has_root_game_payload_entries(&child_dirs, &child_files)
        {
            let mut data_prefix = prefix.clone();
            data_prefix.push("data".into());
            let (data_dirs, data_files) = entries_under(&all, &data_prefix);
            let data_has_xml = matches!(match_fomod_under(&all, &data_prefix), Some((true, _)));
            if looks_like_data_entries(&data_dirs, &data_files) || data_has_xml {
                prefix = data_prefix;
                continue;
            }
        }
        if looks_like_data_entries(&child_dirs, &child_files) {
            return Ok(None);
        }
        let meaningful_files =
            child_files.iter().filter(|f| !crate::layout::NOISE_EXTS.contains(&ext_lower(f).as_str())).count();
        if child_dirs.len() == 1 && meaningful_files == 0 {
            prefix.push(child_dirs[0].to_ascii_lowercase());
            continue;
        }
        break;
    }
    Ok(None)
}

fn match_fomod_under(all: &[&str], prefix: &[String]) -> Option<(bool, String)> {
    let mut script = None;
    for raw in all {
        let comps = crate::paths::components(raw);
        if comps.len() == prefix.len() + 2
            && comps[..prefix.len()].iter().zip(prefix).all(|(a, b)| a.eq_ignore_ascii_case(b))
            && comps[prefix.len()].eq_ignore_ascii_case("fomod")
        {
            let file = comps[prefix.len() + 1];
            if file.eq_ignore_ascii_case("ModuleConfig.xml") {
                return Some((true, raw.to_string()));
            }
            if file.eq_ignore_ascii_case("script.cs") {
                script = Some(raw.to_string());
            }
        }
    }
    script.map(|s| (false, s))
}

fn read_7z_output_capped(sz: &Path, args: &[&std::ffi::OsStr], cap: usize, timeout: Duration) -> Result<Vec<u8>> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let mut child = crate::mo2::quiet_command_path(sz)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("running {}", sz.display()))?;
    let mut stdout = child.stdout.take().context("7-Zip stdout missing")?;
    let mut stderr = child.stderr.take().context("7-Zip stderr missing")?;
    let overflow = Arc::new(AtomicBool::new(false));
    let overflow_flag = overflow.clone();
    let reader = std::thread::spawn(move || -> Result<Vec<u8>> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = stdout.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            if buf.len() + n > cap {
                overflow_flag.store(true, Ordering::Relaxed);
                bail!("7-Zip output exceeded {cap} bytes");
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        Ok(buf)
    });
    // Drain stderr concurrently so a noisy child never deadlocks on a full pipe buffer.
    let err_reader = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match stderr.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let take = MAX_STDERR_BYTES.saturating_sub(buf.len()).min(n);
                    if take > 0 {
                        buf.extend_from_slice(&chunk[..take]);
                    }
                }
            }
        }
        buf
    });
    let start = Instant::now();
    loop {
        if overflow.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = err_reader.join();
            return reader.join().map_err(|_| anyhow!("reading 7-Zip stdout panicked"))?;
        }
        if let Some(status) = child.try_wait()? {
            let out = reader.join().map_err(|_| anyhow!("reading 7-Zip stdout panicked"))??;
            let err_bytes = err_reader.join().unwrap_or_default();
            if !status.success() {
                let err = String::from_utf8_lossy(&err_bytes);
                bail!("7-Zip failed ({}): {}", status, err.trim());
            }
            return Ok(out);
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            let _ = err_reader.join();
            bail!("7-Zip timed out after {}s", timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Inspect `archive` for `fomod/ModuleConfig.xml` without extracting the full archive to disk.
pub fn read_fomod_config(archive: &Path, subdir: Option<&str>) -> Result<FomodProbe> {
    if is_zip(archive) {
        let f = std::fs::File::open(archive)?;
        let mut z = zip::ZipArchive::new(f).with_context(|| format!("opening {}", archive.display()))?;
        if z.len() > MAX_ARCHIVE_ENTRIES {
            bail!("archive {} has too many entries ({} > {MAX_ARCHIVE_ENTRIES})", archive.display(), z.len());
        }
        let mut names = Vec::with_capacity(z.len());
        let mut files_only = Vec::with_capacity(z.len());
        for i in 0..z.len() {
            let entry = z.by_index(i)?;
            let name = entry.name()?.to_string();
            if !entry.is_dir() && !name.ends_with('/') {
                names.push(name);
                files_only.push(i);
            }
        }
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        return match find_fomod_entry(refs, subdir) {
            Err(_) => Ok(FomodProbe::NeedsFullExtract),
            Ok(None) => Ok(FomodProbe::Plain),
            Ok(Some((false, path))) => Ok(FomodProbe::ScriptInstaller(path)),
            Ok(Some((true, target))) => {
                let pos = names.iter().position(|n| n.trim_matches(['/', '\\']) == target).unwrap();
                let entry = z.by_index(files_only[pos])?;
                let mut out = Vec::new();
                entry.take(MAX_FOMOD_XML_BYTES + 1).read_to_end(&mut out)?;
                if out.len() as u64 > MAX_FOMOD_XML_BYTES {
                    bail!("ModuleConfig.xml exceeds {MAX_FOMOD_XML_BYTES} bytes");
                }
                Ok(FomodProbe::Xml(out))
            }
        };
    }

    let Some(sz) = find_7z() else {
        bail!(
            "{} is not a zip, and 7-Zip was not found; install 7-Zip or set PIP_SEVENZIP to 7z.exe",
            archive.display()
        );
    };
    let list_bytes = read_7z_output_capped(
        &sz,
        &[
            std::ffi::OsStr::new("l"),
            std::ffi::OsStr::new("-slt"),
            std::ffi::OsStr::new("-ba"),
            std::ffi::OsStr::new("--"),
            archive.as_os_str(),
        ],
        MAX_7Z_LIST_BYTES,
        SEVENZIP_PROBE_TIMEOUT,
    )?;
    let list_text = String::from_utf8_lossy(&list_bytes);
    let entries = validate_7z_listing(&list_text, MAX_ARCHIVE_ENTRIES, MAX_EXTRACT_BYTES)
        .with_context(|| format!("inspecting {}", archive.display()))?;
    let paths: Vec<String> = entries.into_iter().filter(|e| !e.is_dir).map(|e| e.path).collect();

    let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    match find_fomod_entry(refs, subdir) {
        Err(_) => Ok(FomodProbe::NeedsFullExtract),
        Ok(None) => Ok(FomodProbe::Plain),
        Ok(Some((false, path))) => Ok(FomodProbe::ScriptInstaller(path)),
        Ok(Some((true, target))) => {
            if !is_safe_7z_cli_target(&target) {
                return Ok(FomodProbe::NeedsFullExtract);
            }
            let xml = read_7z_output_capped(
                &sz,
                &[
                    std::ffi::OsStr::new("e"),
                    std::ffi::OsStr::new("-so"),
                    std::ffi::OsStr::new("-sns-"),
                    std::ffi::OsStr::new("--"),
                    archive.as_os_str(),
                    std::ffi::OsStr::new(&target),
                ],
                MAX_FOMOD_XML_BYTES as usize,
                SEVENZIP_PROBE_TIMEOUT,
            )?;
            Ok(FomodProbe::Xml(xml))
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    /// Build a zip from (path, bytes) pairs. Shared with other tests.
    pub fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let f = std::fs::File::create(path).unwrap();
        let mut w = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        for (name, data) in entries {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn extracts_zip_natively() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a.zip");
        make_zip(&a, &[("Data/Test.esp", b"x"), ("readme.txt", b"hi")]);
        let out = t.path().join("out");
        extract(&a, &out).unwrap();
        assert!(out.join("Data/Test.esp").is_file());
    }

    #[test]
    fn non_zip_without_7z_is_a_clear_error_or_works() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a.7z");
        std::fs::write(&a, b"not an archive").unwrap();
        let err = extract(&a, &t.path().join("o")).unwrap_err().to_string();
        assert!(err.contains("7-Zip"), "{err}");
    }

    #[test]
    fn rejects_zip_with_reserved_name_or_symlink() {
        let t = tempfile::tempdir().unwrap();
        let bad = t.path().join("bad.zip");
        make_zip(&bad, &[("CON/test.esp", b"x")]);
        assert!(extract(&bad, &t.path().join("o1")).is_err());

        let sym = t.path().join("sym.zip");
        {
            let f = std::fs::File::create(&sym).unwrap();
            let mut w = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            w.add_symlink("Data/loop", "..", opts).unwrap();
            w.finish().unwrap();
        }
        let err = format!("{:#}", extract(&sym, &t.path().join("o2")).unwrap_err());
        assert!(err.contains("symlink"), "{err}");
    }

    #[test]
    fn reads_fomod_config_from_zip_without_extracting() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("mod.zip");
        make_zip(
            &a,
            &[
                ("Wrapper/FOMOD/ModuleConfig.xml", b"<config><moduleName>X</moduleName></config>"),
                ("Wrapper/big.bin", b"123"),
            ],
        );
        match read_fomod_config(&a, None).unwrap() {
            FomodProbe::Xml(bytes) => assert!(String::from_utf8_lossy(&bytes).contains("<moduleName>X</moduleName>")),
            other => panic!("unexpected probe: {other:?}"),
        }
    }

    #[test]
    fn fomod_probe_matches_layout_with_readme_nested_wrappers_and_fomod_subdir() {
        let t = tempfile::tempdir().unwrap();

        // Wrapper folder alongside a root readme.txt (noise file) must still find FOMOD.
        let with_readme = t.path().join("with-readme.zip");
        make_zip(
            &with_readme,
            &[
                ("readme.txt", b"hello"),
                ("Wrapper/FOMOD/ModuleConfig.xml", b"<config><moduleName>R</moduleName></config>"),
                ("Wrapper/Data/mod.esp", b"x"),
            ],
        );
        match read_fomod_config(&with_readme, None).unwrap() {
            FomodProbe::Xml(bytes) => assert!(String::from_utf8_lossy(&bytes).contains("<moduleName>R</moduleName>")),
            other => panic!("expected Xml when readme sits beside wrapper, got {other:?}"),
        }

        // Data/fomod/ModuleConfig.xml alongside another top-level file must be found.
        let data_fomod = t.path().join("data-fomod.zip");
        make_zip(
            &data_fomod,
            &[
                ("changelog.md", b"notes"),
                ("Data/fomod/ModuleConfig.xml", b"<config><moduleName>D</moduleName></config>"),
            ],
        );
        match read_fomod_config(&data_fomod, None).unwrap() {
            FomodProbe::Xml(bytes) => assert!(String::from_utf8_lossy(&bytes).contains("<moduleName>D</moduleName>")),
            other => panic!("expected Xml under Data/, got {other:?}"),
        }

        // Explicit --subdir naming a .fomod package must request full extract, not Plain.
        let pkg = t.path().join("pkg.zip");
        make_zip(&pkg, &[("A.fomod", b"dummy"), ("B.fomod", b"dummy")]);
        match read_fomod_config(&pkg, Some("A.fomod")).unwrap() {
            FomodProbe::NeedsFullExtract => {}
            other => panic!("expected NeedsFullExtract for .fomod subdir, got {other:?}"),
        }
    }

    #[test]
    fn sevenzip_probe_does_not_deadlock_on_large_stderr() {
        // Spawn a subprocess that writes >16 KiB to stderr and exits non-zero.
        // Without concurrent stderr draining this blocks the OS pipe buffer until timeout.
        #[cfg(windows)]
        let (exe, args): (PathBuf, Vec<&std::ffi::OsStr>) = (
            crate::mo2::system32_exe("cmd.exe"),
            vec![
                std::ffi::OsStr::new("/C"),
                std::ffi::OsStr::new(
                    "(for /L %i in (1,1,2000) do @echo 01234567890123456789012345678901234567890123456789 1>&2) & exit /b 1",
                ),
            ],
        );
        #[cfg(not(windows))]
        let (exe, args): (PathBuf, Vec<&std::ffi::OsStr>) = (
            PathBuf::from("/bin/sh"),
            vec![
                std::ffi::OsStr::new("-c"),
                std::ffi::OsStr::new(
                    "i=0; while [ $i -lt 400 ]; do echo 01234567890123456789012345678901234567890123456789 >&2; i=$((i+1)); done; exit 1",
                ),
            ],
        );
        // Windows cmd.exe executes thousands of echo statements slowly under load;
        // leave ample startup/runtime headroom while still bounding a real pipe deadlock.
        let err = read_7z_output_capped(&exe, &args, 1024 * 1024, Duration::from_secs(15)).unwrap_err().to_string();
        assert!(!err.contains("timed out"), "stderr pipe deadlocked: {err}");
        assert!(err.contains("7-Zip failed"), "{err}");
    }

    #[test]
    fn sevenzip_extract_rejects_oversized_or_symlink_entries_before_extracting() {
        let listing = "\
Path = Data/mod.esp
Size = 100
Attributes = A

Path = Data/evil_link
Size = 10
Attributes = A_ lrwxrwxrwx
";
        assert!(validate_7z_listing(listing, MAX_ARCHIVE_ENTRIES, MAX_EXTRACT_BYTES).is_err());

        let win_reparse = "\
Path = Data/junc
Size = 0
Attributes = DL
";
        assert!(validate_7z_listing(win_reparse, MAX_ARCHIVE_ENTRIES, MAX_EXTRACT_BYTES).is_err());

        let bomb = "\
Path = huge1.bin
Size = 1000
Attributes = A

Path = huge2.bin
Size = 1000
Attributes = A
";
        assert!(validate_7z_listing(bomb, MAX_ARCHIVE_ENTRIES, 1500).is_err());
        assert!(validate_7z_listing(bomb, 1, MAX_EXTRACT_BYTES).is_err());
        assert!(validate_7z_listing(bomb, 10, 5000).is_ok());

        let traversal = "\
Path = ../escape.dll
Size = 10
Attributes = A
";
        assert!(validate_7z_listing(traversal, MAX_ARCHIVE_ENTRIES, MAX_EXTRACT_BYTES).is_err());
    }

    #[test]
    fn fomod_entry_rejects_at_listfile_prefix_for_7z() {
        assert!(!is_safe_7z_cli_target("@listfile/fomod/ModuleConfig.xml"));
        assert!(!is_safe_7z_cli_target("-switch/fomod/ModuleConfig.xml"));
        assert!(!is_safe_7z_cli_target("wild*/fomod/ModuleConfig.xml"));
        assert!(is_safe_7z_cli_target("Wrapper/fomod/ModuleConfig.xml"));
    }

    #[test]
    fn sevenzip_failed_partial_extraction_removes_destination() {
        let Some(sz) = find_7z() else { return };
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir(&src).unwrap();
        let payload = b"distinctive payload for corrupt 7zip fixture";
        std::fs::write(src.join("payload.txt"), payload).unwrap();
        let archive = t.path().join("corrupt.7z");
        let status = crate::mo2::quiet_command_path(&sz)
            .args(["a", "-y", "-mx=0"])
            .arg(&archive)
            .arg("payload.txt")
            .current_dir(&src)
            .status()
            .unwrap();
        assert!(status.success());
        let mut bytes = std::fs::read(&archive).unwrap();
        let offset = bytes.windows(payload.len()).position(|w| w == payload).unwrap();
        bytes[offset] ^= 1;
        std::fs::write(&archive, bytes).unwrap();

        // Verify this fixture lists successfully and actually leaves partial output on failure.
        let raw_out = t.path().join("raw");
        let status = crate::mo2::quiet_command_path(&sz)
            .args(["x", "-y"])
            .arg(format!("-o{}", raw_out.display()))
            .arg(&archive)
            .status()
            .unwrap();
        assert!(!status.success());
        assert!(raw_out.join("payload.txt").is_file());
        let listing = read_7z_output_capped(
            &sz,
            &[
                std::ffi::OsStr::new("l"),
                std::ffi::OsStr::new("-slt"),
                std::ffi::OsStr::new("-ba"),
                std::ffi::OsStr::new("--"),
                archive.as_os_str(),
            ],
            MAX_7Z_LIST_BYTES,
            SEVENZIP_PROBE_TIMEOUT,
        )
        .unwrap();
        validate_7z_listing(&String::from_utf8_lossy(&listing), MAX_ARCHIVE_ENTRIES, MAX_EXTRACT_BYTES).unwrap();

        let out = t.path().join("out");
        let err = format!("{:#}", extract(&archive, &out).unwrap_err());
        assert!(err.contains("7-Zip failed"), "{err}");
        assert!(!out.exists(), "partial extraction destination was not removed");
    }

    #[test]
    fn sevenzip_real_extract_and_fomod_probe_work_when_7z_available() {
        let Some(sz) = find_7z() else { return };
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir_all(src.join("Wrapper/fomod")).unwrap();
        std::fs::write(src.join("readme.txt"), b"notes").unwrap();
        std::fs::write(src.join("Wrapper/fomod/ModuleConfig.xml"), b"<config><moduleName>7zMod</moduleName></config>")
            .unwrap();
        std::fs::write(src.join("Wrapper/mod.esp"), b"esp").unwrap();
        let arch = t.path().join("mod.7z");
        let status = crate::mo2::quiet_command_path(&sz)
            .args(["a", "-y"])
            .arg(&arch)
            .arg(".")
            .current_dir(&src)
            .status()
            .unwrap();
        assert!(status.success());

        match read_fomod_config(&arch, None).unwrap() {
            FomodProbe::Xml(bytes) => {
                assert!(String::from_utf8_lossy(&bytes).contains("<moduleName>7zMod</moduleName>"));
            }
            other => panic!("expected Xml from 7z with readme+wrapper, got {other:?}"),
        }

        let out = t.path().join("out");
        extract(&arch, &out).unwrap();
        assert!(out.join("Wrapper/mod.esp").is_file());
    }

    #[test]
    fn fomod_probe_matches_layout_when_root_esp_coexists_with_data_fomod() {
        let t = tempfile::tempdir().unwrap();
        let zip_path = t.path().join("root-esp-and-data-fomod.zip");
        make_zip(
            &zip_path,
            &[
                ("root.esp", b"esp"),
                ("Data/fomod/ModuleConfig.xml", b"<config><moduleName>Nested</moduleName></config>"),
                ("Data/sub.esp", b"sub"),
            ],
        );

        let extracted = t.path().join("extracted");
        extract(&zip_path, &extracted).unwrap();
        let (layout, _) = crate::layout::detect(&extracted, None).unwrap();
        assert!(matches!(layout, crate::layout::Layout::Data { .. }), "expected Layout::Data, got {layout:?}");

        match read_fomod_config(&zip_path, None).unwrap() {
            FomodProbe::Plain => {}
            other => panic!("FOMOD probe diverged from layout::detect: expected Plain, got {other:?}"),
        }
    }

    #[test]
    fn sevenzip_listing_fails_closed_on_malformed_or_missing_file_size() {
        for bad_size in ["99999999999999999999999999999", "-1", "not-a-number", ""] {
            let listing = format!("Path = Data/mod.esp\nSize = {bad_size}\nAttributes = A\n");
            assert!(
                validate_7z_listing(&listing, MAX_ARCHIVE_ENTRIES, MAX_EXTRACT_BYTES).is_err(),
                "malformed Size = {bad_size:?} should fail closed"
            );
        }

        let dir_empty_size = "Path = Data\nSize = \nFolder = +\nAttributes = D\n";
        assert!(validate_7z_listing(dir_empty_size, MAX_ARCHIVE_ENTRIES, MAX_EXTRACT_BYTES).is_ok());
    }
}
