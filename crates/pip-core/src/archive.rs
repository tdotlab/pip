//! Archive extraction. `.zip` is handled natively; everything else (`.7z`,
//! `.rar`, ...) goes through an external 7-Zip, because most New Vegas mods
//! ship as 7z and nobody should reimplement LZMA2 + RAR for this.
//!
//! 7-Zip lookup order: `PIP_SEVENZIP`, next to the running executable,
//! `PATH`, then the default install folder. Standalone `7za.exe` cannot
//! open RAR; the full `7z.exe` can.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

const NAMES: &[&str] = &["7z.exe", "7za.exe", "7zz.exe", "7z", "7zz", "7za"];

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
    use std::io::Read;
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .map(|_| magic == *b"PK\x03\x04")
        .unwrap_or(false)
}

/// Extract `archive` into `dest`, which is created (and must be empty or
/// missing so stale files never leak into an install).
pub fn extract(archive: &Path, dest: &Path) -> Result<()> {
    if dest.exists() {
        std::fs::remove_dir_all(dest).with_context(|| format!("clearing {}", dest.display()))?;
    }
    std::fs::create_dir_all(dest)?;
    if is_zip(archive) {
        let f = std::fs::File::open(archive)?;
        let mut z = zip::ZipArchive::new(f).with_context(|| format!("opening {}", archive.display()))?;
        // `extract` rejects entries that would escape `dest`.
        z.extract(dest).with_context(|| format!("extracting {}", archive.display()))?;
        return Ok(());
    }
    let Some(sz) = find_7z() else {
        bail!(
            "{} is not a zip, and 7-Zip was not found; install 7-Zip or set PIP_SEVENZIP to 7z.exe",
            archive.display()
        );
    };
    let out = Command::new(&sz)
        .arg("x")
        .arg("-y")
        .arg("-bso0")
        .arg("-bsp0")
        .arg(format!("-o{}", dest.display()))
        .arg("--")
        .arg(archive)
        .output()
        .with_context(|| format!("running {}", sz.display()))?;
    if !out.status.success() {
        bail!("7-Zip failed on {}: {}", archive.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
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
}
