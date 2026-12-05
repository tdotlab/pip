//! Working out what an extracted archive is: a FOMOD installer, a plain
//! Data-folder mod (possibly wrapped in extra folders), or files for the
//! game root.

use anyhow::{Result, bail};
use std::fs;
use std::path::{Path, PathBuf};

const DATA_EXTS: &[&str] = &["esm", "esp", "esl", "bsa"];
const DATA_DIRS: &[&str] = &[
    "meshes",
    "textures",
    "sound",
    "music",
    "menus",
    "nvse",
    "shaders",
    "fonts",
    "strings",
    "scripts",
    "video",
    "lodsettings",
    "config",
    "interface",
    "materials",
    "trees",
    "distantlod",
    "lsdata",
];
/// Files that never decide anything: readmes, images, licenses.
const NOISE_EXTS: &[&str] =
    &["txt", "md", "pdf", "jpg", "jpeg", "png", "gif", "url", "html", "htm", "rtf", "doc", "docx"];

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum Layout {
    /// `root` holds `fomod/ModuleConfig.xml`.
    Fomod { root: PathBuf, config: PathBuf },
    /// `root` is what goes into the mod folder (MO2's virtual Data).
    Data { root: PathBuf },
}

fn ext_of(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

fn entries(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else {
                files.push(p);
            }
        }
    }
    dirs.sort();
    files.sort();
    (dirs, files)
}

fn looks_like_data(dir: &Path) -> bool {
    let (dirs, files) = entries(dir);
    files.iter().any(|f| DATA_EXTS.contains(&ext_of(f).as_str()))
        || dirs.iter().any(|d| {
            let n = d.file_name().unwrap().to_string_lossy().to_ascii_lowercase();
            DATA_DIRS.contains(&n.as_str())
        })
}

fn fomod_config(dir: &Path) -> Option<PathBuf> {
    crate::paths::find_ci(dir, "fomod/ModuleConfig.xml").filter(|p| p.is_file())
}

/// Detect the layout under `extracted`. `subdir` (from the recipe) forces
/// the starting point. Returns the layout plus notes on what was guessed.
pub fn detect(extracted: &Path, subdir: Option<&str>) -> Result<(Layout, Vec<String>)> {
    let mut notes = Vec::new();
    let mut cur = match subdir {
        Some(s) => {
            crate::paths::check_relative(s)?;
            match crate::paths::find_ci(extracted, s) {
                Some(p) if p.is_dir() => p,
                _ => bail!("subdir \"{s}\" not found in the archive"),
            }
        }
        None => extracted.to_path_buf(),
    };
    for _ in 0..8 {
        if let Some(config) = fomod_config(&cur) {
            return Ok((Layout::Fomod { root: cur, config }, notes));
        }
        if looks_like_data(&cur) {
            return Ok((Layout::Data { root: cur }, notes));
        }
        if let Some(data) = crate::paths::child_ci(&cur, "Data").filter(|p| p.is_dir())
            && (looks_like_data(&data) || fomod_config(&data).is_some())
        {
            notes.push(format!("using the archive's {} folder", rel(extracted, &data)));
            cur = data;
            continue;
        }
        let (dirs, files) = entries(&cur);
        let meaningful_files = files.iter().filter(|f| !NOISE_EXTS.contains(&ext_of(f).as_str())).count();
        if dirs.len() == 1 && meaningful_files == 0 {
            cur = dirs[0].clone();
            notes.push(format!("descended into wrapper folder {}", rel(extracted, &cur)));
            continue;
        }
        break;
    }
    notes.push(format!(
        "no plugins or known Data folders found; installing {} as-is (set `subdir` if wrong)",
        rel(extracted, &cur)
    ));
    Ok((Layout::Data { root: cur }, notes))
}

/// For game-root installs (xNVSE): the folder holding the exe/dll files.
pub fn detect_game_root(extracted: &Path, subdir: Option<&str>) -> Result<PathBuf> {
    let mut cur = match subdir {
        Some(s) => crate::paths::find_ci(extracted, s)
            .filter(|p| p.is_dir())
            .ok_or_else(|| anyhow::anyhow!("subdir \"{s}\" not found"))?,
        None => extracted.to_path_buf(),
    };
    for _ in 0..8 {
        let (dirs, files) = entries(&cur);
        if files.iter().any(|f| matches!(ext_of(f).as_str(), "exe" | "dll"))
            || crate::paths::child_ci(&cur, "Data").is_some()
        {
            return Ok(cur);
        }
        if dirs.len() == 1 {
            cur = dirs[0].clone();
            continue;
        }
        break;
    }
    bail!("could not find game files (exe/dll or Data) in the archive; set `subdir`")
}

fn rel(base: &Path, p: &Path) -> String {
    let r = p.strip_prefix(base).unwrap_or(p).to_string_lossy().replace('\\', "/");
    if r.is_empty() { ".".into() } else { r }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(root: &Path, rel: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"x").unwrap();
    }

    #[test]
    fn plain_and_wrapped_data() {
        let t = tempfile::tempdir().unwrap();
        touch(t.path(), "Wrapper/Data/Meshes/a.nif");
        touch(t.path(), "Wrapper/readme.txt");
        let (l, notes) = detect(t.path(), None).unwrap();
        assert_eq!(l, Layout::Data { root: t.path().join("Wrapper/Data") });
        assert_eq!(notes.len(), 2, "{notes:?}");
    }

    #[test]
    fn finds_fomod_case_insensitively() {
        let t = tempfile::tempdir().unwrap();
        touch(t.path(), "Mod/FOMOD/moduleconfig.xml");
        touch(t.path(), "Mod/00 Core/a.esp");
        assert!(matches!(detect(t.path(), None).unwrap().0, Layout::Fomod { .. }));
    }

    #[test]
    fn game_root_finds_exe() {
        let t = tempfile::tempdir().unwrap();
        touch(t.path(), "xnvse/nvse_loader.exe");
        touch(t.path(), "xnvse/Data/NVSE/x.txt");
        assert_eq!(detect_game_root(t.path(), None).unwrap(), t.path().join("xnvse"));
    }

    #[test]
    fn unknown_content_is_installed_as_is_with_a_note() {
        let t = tempfile::tempdir().unwrap();
        touch(t.path(), "a/x.dat");
        touch(t.path(), "b/y.dat");
        let (l, notes) = detect(t.path(), None).unwrap();
        assert_eq!(l, Layout::Data { root: t.path().to_path_buf() });
        assert!(notes[0].contains("as-is"));
    }
}
