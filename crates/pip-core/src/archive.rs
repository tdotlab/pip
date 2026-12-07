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
const SEVENZIP_PROBE_TIMEOUT: Duration = Duration::from_secs(30);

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

/// Extract `archive` into `dest`, which is created (and must be empty or
/// missing so stale files never leak into an install).
pub fn extract(archive: &Path, dest: &Path) -> Result<()> {
    if dest.exists() {
        crate::paths::remove_dir_all_force(dest).with_context(|| format!("clearing {}", dest.display()))?;
    }
    std::fs::create_dir_all(dest)?;
    let res = if is_zip(archive) {
        extract_zip_safe(archive, dest).with_context(|| format!("extracting {}", archive.display()))
    } else {
        let Some(sz) = find_7z() else {
            bail!(
                "{} is not a zip, and 7-Zip was not found; install 7-Zip or set PIP_SEVENZIP to 7z.exe",
                archive.display()
            );
        };
        let out = crate::mo2::quiet_command_path(&sz)
            .arg("x")
            .arg("-y")
            .arg("-bso0")
            .arg("-bsp0")
            .arg("-sns-")
            .arg(format!("-o{}", dest.display()))
            .arg("--")
            .arg(archive)
            .output()
            .with_context(|| format!("running {}", sz.display()))?;
        if !out.status.success() {
            bail!("7-Zip failed on {}: {}", archive.display(), String::from_utf8_lossy(&out.stderr).trim());
        }
        sanitize_extracted(dest)
    };
    if res.is_err() {
        let _ = crate::paths::remove_dir_all_force(dest);
    }
    res
}

fn find_fomod_entry<'a, I>(entries: I, subdir: Option<&str>) -> Result<Option<(bool, String)>>
where
    I: IntoIterator<Item = &'a str>,
{
    let all: Vec<&str> = entries.into_iter().map(|s| s.trim_matches(['/', '\\'])).filter(|s| !s.is_empty()).collect();
    if let Some(sub) = subdir {
        crate::paths::check_relative(sub)?;
        let prefix: Vec<String> = crate::paths::components(sub).into_iter().map(|s| s.to_ascii_lowercase()).collect();
        if sub.to_ascii_lowercase().ends_with(".fomod") {
            return Ok(None);
        }
        return Ok(match_fomod_under(&all, &prefix));
    }
    if all.iter().any(|p| p.to_ascii_lowercase().ends_with(".fomod")) {
        // Contains a FOMM .fomod sub-archive; caller must extract to unpack it.
        return Err(anyhow!("__NEEDS_FULL__"));
    }
    if let Some(found) = match_fomod_under(&all, &[]) {
        return Ok(Some(found));
    }
    // Check single wrapper folder (e.g. `Wrapper/fomod/ModuleConfig.xml`).
    let mut tops: Vec<String> =
        all.iter().filter_map(|p| crate::paths::components(p).first().map(|s| s.to_string())).collect();
    tops.sort_by_key(|a| a.to_ascii_lowercase());
    tops.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    if tops.len() == 1 {
        let prefix = vec![tops[0].to_ascii_lowercase()];
        return Ok(match_fomod_under(&all, &prefix));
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
    let mut child = crate::mo2::quiet_command_path(sz)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("running {}", sz.display()))?;
    let mut stdout = child.stdout.take().context("7-Zip stdout missing")?;
    let reader = std::thread::spawn(move || -> Result<Vec<u8>> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = stdout.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            if buf.len() + n > cap {
                bail!("7-Zip output exceeded {cap} bytes");
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        Ok(buf)
    });
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            let out = reader.join().map_err(|_| anyhow!("reading 7-Zip stdout panicked"))??;
            if !status.success() {
                let mut err = String::new();
                if let Some(mut s) = child.stderr.take() {
                    let _ = s.read_to_string(&mut err);
                }
                bail!("7-Zip failed ({}): {}", status, err.trim());
            }
            return Ok(out);
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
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
        8 * 1024 * 1024,
        SEVENZIP_PROBE_TIMEOUT,
    )?;
    let list_text = String::from_utf8_lossy(&list_bytes);
    let mut paths = Vec::new();
    let mut cur_path: Option<String> = None;
    let mut is_dir = false;
    for line in list_text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            if let Some(p) = cur_path.take()
                && !is_dir
            {
                paths.push(p);
            }
            is_dir = false;
            continue;
        }
        if let Some(p) = line.strip_prefix("Path = ") {
            cur_path = Some(p.to_string());
        } else if let Some(attrs) = line.strip_prefix("Attributes = ")
            && attrs.starts_with('D')
        {
            is_dir = true;
        } else if line == "Folder = +" {
            is_dir = true;
        }
    }
    if let Some(p) = cur_path
        && !is_dir
    {
        paths.push(p);
    }

    let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    match find_fomod_entry(refs, subdir) {
        Err(_) => Ok(FomodProbe::NeedsFullExtract),
        Ok(None) => Ok(FomodProbe::Plain),
        Ok(Some((false, path))) => Ok(FomodProbe::ScriptInstaller(path)),
        Ok(Some((true, target))) => {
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
}
