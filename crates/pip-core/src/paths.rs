//! Path helpers. Mod archives are authored on Windows by people who do not
//! care about case, so every lookup inside an extracted archive is
//! case-insensitive and accepts either slash.

use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};

/// Split a mod-author path ("Textures\\Foo/bar.dds") into clean components.
pub fn components(rel: &str) -> Vec<&str> {
    rel.split(['/', '\\']).filter(|c| !c.is_empty() && *c != ".").collect()
}

/// Reject paths that would escape their root.
pub fn check_relative(rel: &str) -> Result<()> {
    for c in components(rel) {
        if c == ".." || c.contains(':') {
            bail!("unsafe path in archive or recipe: {rel}");
        }
    }
    Ok(())
}

/// Find `rel` under `root`, ignoring case. Returns the real on-disk path.
pub fn find_ci(root: &Path, rel: &str) -> Option<PathBuf> {
    check_relative(rel).ok()?;
    let mut cur = root.to_path_buf();
    // Always scan rather than trusting `exists()`: on Windows that succeeds
    // for any casing, and callers want the name as it is on disk.
    for part in components(rel) {
        let mut exact = None;
        let mut loose = None;
        for e in fs::read_dir(&cur).ok()?.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name == part {
                exact = Some(e.path());
                break;
            }
            if loose.is_none() && name.eq_ignore_ascii_case(part) {
                loose = Some(e.path());
            }
        }
        cur = exact.or(loose)?;
    }
    Some(cur)
}

/// Child of `dir` whose name matches `name` ignoring case.
pub fn child_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .find_map(|e| if e.file_name().to_string_lossy().eq_ignore_ascii_case(name) { Some(e.path()) } else { None })
}

/// Copy `src` (file or directory) to `dst`, merging into existing
/// directories and overwriting files. Directory names that already exist
/// with different case are reused, so `Textures` and `textures` merge.
pub fn copy_merge(src: &Path, dst: &Path) -> Result<u64> {
    let meta = fs::metadata(src).with_context(|| format!("reading {}", src.display()))?;
    if meta.is_file() {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(src, dst).with_context(|| format!("copying {} to {}", src.display(), dst.display()))?;
        return Ok(1);
    }
    fs::create_dir_all(dst)?;
    let mut n = 0;
    for e in fs::read_dir(src)? {
        let e = e?;
        let name = e.file_name();
        let name_str = name.to_string_lossy();
        let target = child_ci(dst, &name_str).unwrap_or_else(|| dst.join(&name));
        n += copy_merge(&e.path(), &target)?;
    }
    Ok(n)
}

/// Join a relative mod path onto `root`, reusing existing directories
/// regardless of case. Used when placing FOMOD files.
pub fn join_ci_create(root: &Path, rel: &str) -> Result<PathBuf> {
    check_relative(rel)?;
    let mut cur = root.to_path_buf();
    for part in components(rel) {
        cur = child_ci(&cur, part).unwrap_or_else(|| cur.join(part));
    }
    Ok(cur)
}

/// Seconds since the Unix epoch, used for backup folder names.
pub fn timestamp() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    secs.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_paths_ignoring_case_and_slashes() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("Data/Textures")).unwrap();
        fs::write(t.path().join("Data/Textures/Foo.DDS"), b"x").unwrap();
        let p = find_ci(t.path(), "data\\textures/foo.dds").unwrap();
        assert!(p.ends_with("Foo.DDS"));
        assert!(find_ci(t.path(), "data/missing").is_none());
    }

    #[test]
    fn rejects_escaping_paths() {
        assert!(check_relative("../evil.dll").is_err());
        assert!(check_relative("C:\\Windows\\x").is_err());
        assert!(check_relative("meshes/ok.nif").is_ok());

        let t = tempfile::tempdir().unwrap();
        let outside = t.path().join("secret.txt");
        fs::write(&outside, b"no").unwrap();
        let sub = t.path().join("sub");
        fs::create_dir(&sub).unwrap();
        assert!(find_ci(&sub, "../secret.txt").is_none());
        assert!(find_ci(&sub, &outside.to_string_lossy()).is_none());
    }

    #[test]
    fn merge_reuses_differently_cased_dirs() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        let dst = t.path().join("dst");
        fs::create_dir_all(src.join("textures")).unwrap();
        fs::write(src.join("textures/a.dds"), b"a").unwrap();
        fs::create_dir_all(dst.join("Textures")).unwrap();
        copy_merge(&src, &dst).unwrap();
        assert!(dst.join("Textures/a.dds").exists());
        assert!(!dst.join("textures").exists() || cfg!(windows));
    }
}
