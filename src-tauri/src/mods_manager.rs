use crate::models::ModEntry;
use crate::storage::{exists_no_follow, metadata_no_links, move_no_replace, validate_component};
use chrono::{DateTime, Local};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub fn list_mods(working_dir: &str) -> Result<Vec<ModEntry>, String> {
    let mut result = Vec::new();
    for folder in ["mods", "plugins"] {
        let dir = validate_mod_folder(working_dir, folder)?;
        if !exists_no_follow(&dir).map_err(|e| format!("Failed to inspect {folder}: {e}"))? {
            continue;
        }
        let entries =
            fs::read_dir(&dir).map_err(|e| format!("Failed to read {folder} directory: {e}"))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("Failed to scan {folder}: {e}"))?;
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let lower = name.to_lowercase();
            if !lower.ends_with(".jar") && !lower.ends_with(".jar.disabled") {
                continue;
            }
            validate_mod_filename(name)?;
            let meta = metadata_no_links(&path)?;
            if !meta.is_file() {
                continue;
            }
            result.push(entry_from_metadata(folder, name, &meta));
        }
    }

    result.sort_by(|a, b| {
        a.folder.cmp(&b.folder).then_with(|| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
        })
    });
    Ok(result)
}

fn entry_from_metadata(folder: &str, name: &str, meta: &fs::Metadata) -> ModEntry {
    let enabled = name.to_lowercase().ends_with(".jar");
    let suffix_len = if enabled {
        ".jar".len()
    } else {
        ".jar.disabled".len()
    };
    let modified_at = meta
        .modified()
        .ok()
        .map(|t| {
            let dt: DateTime<Local> = t.into();
            dt.format("%Y-%m-%d %H:%M").to_string()
        })
        .unwrap_or_default();
    ModEntry {
        folder: folder.to_string(),
        file_name: name.to_string(),
        display_name: name[..name.len() - suffix_len].to_string(),
        enabled,
        size_bytes: meta.len(),
        modified_at,
    }
}

pub fn toggle_mod(working_dir: &str, folder: &str, file_name: &str) -> Result<ModEntry, String> {
    let dir = validate_mod_folder(working_dir, folder)?;
    validate_mod_filename(file_name)?;
    let src = dir.join(file_name);
    let meta = metadata_no_links(&src)?;
    if !meta.is_file() {
        return Err(format!("Mod is not a regular file: {file_name}"));
    }

    let new_name = if file_name.to_lowercase().ends_with(".jar") {
        format!("{file_name}.disabled")
    } else {
        file_name[..file_name.len() - ".disabled".len()].to_string()
    };
    validate_mod_filename(&new_name)?;
    let dst = dir.join(&new_name);
    move_no_replace(&src, &dst)
        .map_err(|e| format!("Failed to rename {file_name}; target must not exist: {e}"))?;
    Ok(entry_from_metadata(folder, &new_name, &meta))
}

pub fn add_mods(
    working_dir: &str,
    folder: &str,
    source_paths: &[String],
) -> Result<Vec<ModEntry>, String> {
    if source_paths.is_empty() {
        return list_mods(working_dir);
    }
    let dir = validate_mod_folder(working_dir, folder)?;
    let dir_existed =
        exists_no_follow(&dir).map_err(|e| format!("Failed to inspect {folder}: {e}"))?;
    let mut existing = HashSet::new();
    if dir_existed {
        for entry in fs::read_dir(&dir).map_err(|e| format!("Failed to read {folder}: {e}"))? {
            let entry = entry.map_err(|e| format!("Failed to scan {folder}: {e}"))?;
            let name = entry.file_name().to_string_lossy().to_lowercase();
            existing.insert(name);
        }
    }

    // Validate the entire selection before creating any files. Disabled variants
    // also reserve the original basename so users cannot accidentally duplicate a mod.
    let mut planned = Vec::with_capacity(source_paths.len());
    let mut names = HashSet::new();
    for src_str in source_paths {
        let src = PathBuf::from(src_str);
        let meta = metadata_no_links(&src)?;
        if !meta.is_file() {
            return Err(format!("Selected path is not a regular file: {src_str}"));
        }
        let name = src
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| format!("Invalid filename: {src_str}"))?
            .to_string();
        validate_mod_filename(&name)?;
        let key = name.to_lowercase();
        if !key.ends_with(".jar") {
            return Err(format!("Expected .jar file, got: {name}"));
        }
        if !names.insert(key.clone())
            || existing.contains(&key)
            || existing.contains(&format!("{key}.disabled"))
        {
            return Err(format!(
                "Файл мода уже существует (включая отключённый): {name}"
            ));
        }
        planned.push((src, name, meta.len()));
    }

    if !dir_existed {
        // Root is a checked canonical existing directory; do not make nested paths.
        fs::create_dir(&dir).map_err(|e| format!("Failed to create {folder}: {e}"))?;
    }
    let stage = dir.join(format!(".serverdock-mod-stage-{}", Uuid::new_v4()));
    if let Err(e) = fs::create_dir(&stage) {
        if !dir_existed {
            let _ = fs::remove_dir(&dir);
        }
        return Err(format!("Failed to create staging directory: {e}"));
    }

    let mut committed: Vec<String> = Vec::new();
    let result = (|| {
        for (src, name, size) in &planned {
            let mut input = File::open(src).map_err(|e| format!("Failed to open {name}: {e}"))?;
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(stage.join(name))
                .map_err(|e| format!("Failed to stage {name}: {e}"))?;
            let copied = io::copy(&mut input, &mut out)
                .map_err(|e| format!("Failed to copy {name}: {e}"))?;
            if copied != *size {
                return Err(format!("Файл изменился во время копирования: {name}"));
            }
            out.sync_all()
                .map_err(|e| format!("Failed to flush {name}: {e}"))?;
        }

        // Each OS move is no-replace. If any collision/failure appears after
        // preflight, undo this batch only, not pre-existing mods.
        for (_, name, _) in &planned {
            move_no_replace(&stage.join(name), &dir.join(name))
                .map_err(|e| format!("Failed to install {name}: {e}"))?;
            committed.push(name.clone());
        }
        list_mods(working_dir)
    })();

    if let Err(error) = result {
        let mut rollback_errors = Vec::new();
        for name in committed.iter().rev() {
            if let Err(e) = move_no_replace(&dir.join(name), &stage.join(name)) {
                rollback_errors.push(format!("{name}: {e}"));
            }
        }
        if !rollback_errors.is_empty() {
            return Err(format!(
                "{error}; откат не завершён: {}. Проверьте папку {}.",
                rollback_errors.join("; "),
                stage.display()
            ));
        }
        // Only this operation's known files can exist in the unique stage.
        clear_stage(&stage, &planned);
        if !dir_existed {
            let _ = fs::remove_dir(&dir);
        }
        return Err(error);
    }

    clear_stage(&stage, &planned);
    result
}

fn clear_stage(stage: &Path, planned: &[(PathBuf, String, u64)]) {
    // No recursive deletion, only files explicitly staged by this invocation.
    for (_, name, _) in planned {
        let file = stage.join(name);
        if let Ok(meta) = metadata_no_links(&file) {
            if meta.is_file() {
                let _ = fs::remove_file(&file);
            }
        }
    }
    let _ = fs::remove_dir(stage);
}

pub fn delete_mod(working_dir: &str, folder: &str, file_name: &str) -> Result<(), String> {
    let dir = validate_mod_folder(working_dir, folder)?;
    validate_mod_filename(file_name)?;
    let target = dir.join(file_name);
    if !metadata_no_links(&target)?.is_file() {
        return Err(format!("Mod is not a regular file: {file_name}"));
    }
    fs::remove_file(&target).map_err(|e| format!("Failed to delete {file_name}: {e}"))
}

fn validate_mod_folder(working_dir: &str, folder: &str) -> Result<PathBuf, String> {
    if folder != "mods" && folder != "plugins" {
        return Err("Folder must be either 'mods' or 'plugins'".to_string());
    }
    let root = crate::storage::canonical_directory_no_links(Path::new(working_dir))?;
    let dir = root.join(folder);
    if exists_no_follow(&dir).map_err(|e| format!("Failed to inspect {folder}: {e}"))?
        && !metadata_no_links(&dir)?.is_dir()
    {
        return Err(format!("Expected directory: {}", dir.display()));
    }
    Ok(dir)
}

fn validate_mod_filename(file_name: &str) -> Result<(), String> {
    validate_component(file_name)?;
    let lower = file_name.to_lowercase();
    if !lower.ends_with(".jar") && !lower.ends_with(".jar.disabled") {
        return Err("Only .jar and .jar.disabled files are allowed".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn fixture() -> PathBuf {
        let tmp = std::env::temp_dir().join(format!("sd_mods_test_{}", Uuid::new_v4()));
        fs::create_dir_all(tmp.join("server/mods")).unwrap();
        fs::create_dir_all(tmp.join("source")).unwrap();
        tmp
    }

    #[test]
    fn toggle_mod_renames_safely() {
        let tmp = fixture();
        let server = tmp.join("server");
        fs::write(server.join("mods/lithium.jar"), b"fakejar").unwrap();
        let dir = server.to_string_lossy().to_string();

        let listed = list_mods(&dir).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].enabled);

        let disabled = toggle_mod(&dir, "mods", "lithium.jar").unwrap();
        assert!(!disabled.enabled);
        assert_eq!(disabled.file_name, "lithium.jar.disabled");
        assert!(server.join("mods/lithium.jar.disabled").is_file());

        let reenabled = toggle_mod(&dir, "mods", "lithium.jar.disabled").unwrap();
        assert!(reenabled.enabled);
        assert_eq!(reenabled.file_name, "lithium.jar");
        assert!(server.join("mods/lithium.jar").is_file());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn add_mods_batch_preflight_does_not_overwrite_or_partially_install() {
        let tmp = fixture();
        let server = tmp.join("server");
        let dir = server.to_string_lossy().to_string();
        fs::write(server.join("mods/existing.jar"), b"old").unwrap();
        fs::write(tmp.join("source/new.jar"), b"new").unwrap();
        fs::write(tmp.join("source/EXISTING.jar"), b"different").unwrap();
        let paths = ["new.jar", "EXISTING.jar"]
            .iter()
            .map(|n| tmp.join("source").join(n).to_string_lossy().to_string())
            .collect::<Vec<_>>();
        assert!(add_mods(&dir, "mods", &paths).is_err());
        assert_eq!(fs::read(server.join("mods/existing.jar")).unwrap(), b"old");
        assert!(!server.join("mods/new.jar").exists());
        assert_eq!(fs::read_dir(server.join("mods")).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn add_mods_duplicate_and_disabled_name_rejected() {
        let tmp = fixture();
        let server = tmp.join("server");
        let dir = server.to_string_lossy().to_string();
        fs::write(server.join("mods/item.jar.disabled"), b"old").unwrap();
        let item = tmp.join("source/item.jar");
        fs::write(&item, b"new").unwrap();
        let path = item.to_string_lossy().to_string();
        assert!(add_mods(&dir, "mods", &[path]).is_err());
        let other = tmp.join("source/new.jar");
        fs::write(&other, b"new").unwrap();
        let path = other.to_string_lossy().to_string();
        assert!(add_mods(&dir, "mods", &[path.clone(), path]).is_err());
        assert_eq!(fs::read_dir(server.join("mods")).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn valid_batch_install_and_invalid_delete() {
        let tmp = fixture();
        let server = tmp.join("server");
        let dir = server.to_string_lossy().to_string();
        fs::write(tmp.join("source/a.jar"), b"aa").unwrap();
        fs::write(tmp.join("source/b.jar"), b"bb").unwrap();
        fs::write(server.join("mods/config.txt"), b"leave it").unwrap();
        let paths = ["a.jar", "b.jar"]
            .iter()
            .map(|n| tmp.join("source").join(n).to_string_lossy().to_string())
            .collect::<Vec<_>>();
        let installed = add_mods(&dir, "mods", &paths).unwrap();
        assert_eq!(installed.len(), 2);
        assert_eq!(fs::read(server.join("mods/a.jar")).unwrap(), b"aa");
        assert_eq!(fs::read(server.join("mods/b.jar")).unwrap(), b"bb");
        assert_eq!(fs::read_dir(server.join("mods")).unwrap().count(), 3);
        assert!(delete_mod(&dir, "mods", "config.txt").is_err());
        assert!(delete_mod(&dir, "mods", "..\\a.jar").is_err());
        assert_eq!(
            fs::read(server.join("mods/config.txt")).unwrap(),
            b"leave it"
        );
        let _ = fs::remove_dir_all(&tmp);
    }
}
