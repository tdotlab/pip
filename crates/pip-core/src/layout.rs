//! Working out what an extracted archive is: a FOMOD installer, a plain
//! Data-folder mod (possibly wrapped in extra folders), or files for the
//! game root. Old FOMM packages (a `.fomod` file inside the download) are
//! unpacked on the way; C# script installers are refused, because installing
//! their whole archive would not be what the script does.

use anyhow::{Result, bail};
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) const DATA_EXTS: &[&str] = &["esm", "esp", "esl", "bsa"];
pub(crate) const DATA_DIRS: &[&str] = &[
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
pub(crate) const NOISE_EXTS: &[&str] =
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

fn script_installer(dir: &Path) -> Option<PathBuf> {
    crate::paths::find_ci(dir, "fomod/script.cs").filter(|p| p.is_file())
}

fn is_package(p: &Path) -> bool {
    p.is_file() && ext_of(p) == "fomod"
}

/// Extract a FOMM package next to itself. `extracted` trees are scratch, so
/// writing into one is harmless.
fn unpack(base: &Path, package: &Path, notes: &mut Vec<String>) -> Result<PathBuf> {
    let name = package.file_name().unwrap().to_string_lossy();
    let dest = package.with_file_name(format!("{name}.pip-unpacked"));
    crate::archive::extract(package, &dest)?;
    notes.push(format!("unpacked the FOMM package {}", rel(base, package)));
    Ok(dest)
}

/// Detect the layout under `extracted`, which must be a scratch directory.
/// `subdir` (from the recipe) forces the starting point: a folder, or one of
/// several `.fomod` packages. Naming a folder also means "install this even if
/// it came with a script installer". Returns the layout plus notes on what was
/// guessed.
pub fn detect(extracted: &Path, subdir: Option<&str>) -> Result<(Layout, Vec<String>)> {
    let mut notes = Vec::new();
    let mut forced_folder = false;
    let mut cur = match subdir {
        Some(s) => {
            crate::paths::check_relative(s)?;
            match crate::paths::find_ci(extracted, s) {
                Some(p) if p.is_dir() => {
                    forced_folder = true;
                    p
                }
                Some(p) if is_package(&p) => unpack(extracted, &p, &mut notes)?,
                _ => bail!("subdir \"{s}\" not found in the archive"),
            }
        }
        None => extracted.to_path_buf(),
    };
    for _ in 0..8 {
        if let Some(config) = fomod_config(&cur) {
            return Ok((Layout::Fomod { root: cur, config }, notes));
        }
        if let Some(script) = script_installer(&cur)
            && !forced_folder
        {
            let at = rel(extracted, &cur);
            bail!(
                "this archive uses a C# script installer ({}), which pipmod cannot run. \
                 Pick another file on the mod page (one with an XML FOMOD or no installer), \
                 make the mod a manual step, or, if installing a whole folder is really \
                 right, set `subdir = \"{at}\"` or a folder under it",
                rel(extracted, &script)
            );
        }
        if let Some(data) = crate::paths::child_ci(&cur, "Data").filter(|p| p.is_dir())
            && !has_root_game_payload(&cur)
            && (looks_like_data(&data) || fomod_config(&data).is_some())
        {
            notes.push(format!("using the archive's {} folder", rel(extracted, &data)));
            cur = data;
            continue;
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
        let packages: Vec<&PathBuf> = files.iter().filter(|f| is_package(f)).collect();
        match packages.as_slice() {
            [] => {}
            [one] => {
                cur = unpack(extracted, one, &mut notes)?;
                continue;
            }
            many => bail!(
                "the archive holds several FOMM packages ({}); set `subdir` to the one to install",
                many.iter().map(|p| rel(extracted, p)).collect::<Vec<_>>().join(", ")
            ),
        }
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

fn has_root_game_payload(dir: &Path) -> bool {
    let (dirs, files) = entries(dir);
    files.iter().any(|f| DATA_EXTS.contains(&ext_of(f).as_str()))
        || dirs.iter().any(|d| {
            let n = d.file_name().unwrap().to_string_lossy().to_ascii_lowercase();
            matches!(n.as_str(), "meshes" | "textures" | "nvse")
        })
}

/// For game-root installs (xNVSE): the folder holding the exe/dll files.
pub fn detect_game_root(extracted: &Path, subdir: Option<&str>) -> Result<PathBuf> {
    let explicit = subdir.is_some();
    let mut cur = match subdir {
        Some(s) => {
            crate::paths::check_relative(s)?;
            crate::paths::find_ci(extracted, s)
                .filter(|p| p.is_dir())
                .ok_or_else(|| anyhow::anyhow!("subdir \"{s}\" not found"))?
        }
        None => extracted.to_path_buf(),
    };
    if explicit {
        return Ok(cur);
    }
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
    fn script_installer_is_refused_unless_a_folder_is_named() {
        let t = tempfile::tempdir().unwrap();
        touch(t.path(), "Wrapper/FOMOD/Script.cs");
        touch(t.path(), "Wrapper/Option A/meshes/a.nif");
        let err = detect(t.path(), None).unwrap_err().to_string();
        assert!(err.contains("script installer") && err.contains("subdir = \"Wrapper\""), "{err}");
        let (l, _) = detect(t.path(), Some("Wrapper/Option A")).unwrap();
        assert_eq!(l, Layout::Data { root: t.path().join("Wrapper/Option A") });
        // The suggested override works even at the archive's top level.
        assert!(detect(t.path(), Some(".")).is_ok());
    }

    #[test]
    fn script_beside_plugins_is_still_refused() {
        let t = tempfile::tempdir().unwrap();
        touch(t.path(), "fomod/script.cs");
        touch(t.path(), "a.esp");
        assert!(detect(t.path(), None).is_err());
    }

    #[test]
    fn xml_installer_wins_over_a_script() {
        let t = tempfile::tempdir().unwrap();
        touch(t.path(), "fomod/script.cs");
        touch(t.path(), "fomod/ModuleConfig.xml");
        assert!(matches!(detect(t.path(), None).unwrap().0, Layout::Fomod { .. }));
    }

    fn package(root: &Path, name: &str, entries: &[(&str, &[u8])]) {
        crate::archive::tests::make_zip(&root.join(name), entries);
    }

    #[test]
    fn unpacks_a_fomm_package_beside_a_readme() {
        let t = tempfile::tempdir().unwrap();
        touch(t.path(), "readme.txt");
        package(t.path(), "Mod.fomod", &[("fomod/ModuleConfig.xml", b"<config/>"), ("core/a.esp", b"x")]);
        let (l, notes) = detect(t.path(), None).unwrap();
        let Layout::Fomod { root, config } = l else { panic!("{l:?}") };
        assert!(config.is_file() && root.join("core/a.esp").is_file());
        assert!(notes[0].contains("unpacked") && notes[0].contains("Mod.fomod"), "{notes:?}");
    }

    #[test]
    fn several_packages_need_a_subdir_naming_one() {
        let t = tempfile::tempdir().unwrap();
        package(t.path(), "A.fomod", &[("a.esp", b"x")]);
        package(t.path(), "B.fomod", &[("b.esp", b"x")]);
        let err = detect(t.path(), None).unwrap_err().to_string();
        assert!(err.contains("A.fomod") && err.contains("B.fomod"), "{err}");
        let (l, _) = detect(t.path(), Some("b.fomod")).unwrap();
        let Layout::Data { root } = l else { panic!("{l:?}") };
        assert!(root.join("b.esp").is_file());
    }

    #[test]
    fn choosing_a_package_does_not_override_its_script() {
        let t = tempfile::tempdir().unwrap();
        package(t.path(), "A.fomod", &[("fomod/script.cs", b"x"), ("a.esp", b"x")]);
        assert!(detect(t.path(), Some("A.fomod")).is_err());
    }

    #[test]
    fn detect_game_root_rejects_unsafe_subdir() {
        let t = tempfile::tempdir().unwrap();
        let err = detect_game_root(t.path(), Some("../outside")).unwrap_err().to_string();
        assert!(err.contains("unsafe path"), "{err}");
        assert!(detect_game_root(t.path(), Some("C:\\Windows")).is_err());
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

    #[test]
    fn prefers_nested_data_over_config_folder_and_accepts_explicit_game_root_subdir() {
        let t = tempfile::tempdir().unwrap();
        touch(t.path(), "config/install.ini");
        touch(t.path(), "Data/Mod.esp");
        let (l, _) = detect(t.path(), None).unwrap();
        assert_eq!(l, Layout::Data { root: t.path().join("Data") });

        let g = tempfile::tempdir().unwrap();
        touch(g.path(), "CustomConfig/fallout_custom.ini");
        assert_eq!(detect_game_root(g.path(), Some("CustomConfig")).unwrap(), g.path().join("CustomConfig"));
    }
}
