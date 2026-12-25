use crate::models::{AppSettings, ServerProfile};
use serde::Serialize;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};
use uuid::Uuid;

pub struct StoragePaths {
    pub servers_file: PathBuf,
    pub settings_file: PathBuf,
}

impl StoragePaths {
    pub fn from_app(app: &AppHandle) -> Result<Self, String> {
        let dir = app
            .path()
            .app_data_dir()
            .map_err(|e| format!("Failed to resolve AppData directory: {e}"))?;
        fs::create_dir_all(&dir)
            .map_err(|e| format!("Failed to create AppData directory {}: {e}", dir.display()))?;
        Ok(Self {
            servers_file: dir.join("servers.json"),
            settings_file: dir.join("settings.json"),
        })
    }
}

pub fn load_servers(path: &Path) -> Result<Vec<ServerProfile>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read servers file {}: {e}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(&raw)
        .map_err(|e| format!("Failed to parse servers JSON {}: {e}", path.display()))
}

pub fn save_servers(path: &Path, servers: &[ServerProfile]) -> Result<(), String> {
    write_json_atomic(path, servers)
}

pub fn load_settings(path: &Path) -> Result<AppSettings, String> {
    if !path.exists() {
        return Ok(AppSettings::default());
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read settings file {}: {e}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok(AppSettings::default());
    }
    serde_json::from_str(&raw)
        .map_err(|e| format!("Failed to parse settings JSON {}: {e}", path.display()))
}

pub fn save_settings(path: &Path, settings: &AppSettings) -> Result<(), String> {
    write_json_atomic(path, settings)
}

/// A Windows-safe single filename (also checked on other test platforms).
pub(crate) fn validate_component(name: &str) -> Result<(), String> {
    let bad = name.is_empty()
        || name == "."
        || name == ".."
        || name.ends_with('.')
        || name.ends_with(' ')
        || name
            .chars()
            .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c));
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|p| {
        stem.strip_prefix(p).is_some_and(|s| {
            matches!(
                s,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    if bad || reserved {
        return Err(format!("Недопустимое имя файла/папки: {name}"));
    }
    Ok(())
}

pub(crate) fn is_link_or_reparse(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reject NTFS junctions and other reparse points, not only symlinks.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub(crate) fn metadata_no_links(path: &Path) -> Result<fs::Metadata, String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|e| format!("Не удалось проверить {}: {e}", path.display()))?;
    if is_link_or_reparse(&metadata) {
        return Err(format!(
            "Ссылка или reparse point не поддерживается: {}",
            path.display()
        ));
    }
    Ok(metadata)
}

/// Resolve existing directories without following a raw symlink/junction/reparse
/// component first. Drive/prefix/UNC roots are not treated as directory aliases.
/// Destructive operations must also re-check this identity before commit.
pub(crate) fn canonical_directory_no_links(path: &Path) -> Result<PathBuf, String> {
    use std::path::Component;
    if !path.is_absolute() {
        return Err("Рабочая папка должна иметь абсолютный путь".to_string());
    }
    let mut current = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => current.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err("Переход к родительской папке в рабочем пути запрещён".to_string())
            }
            Component::Normal(name) => {
                current.push(name);
                if !metadata_no_links(&current)?.is_dir() {
                    return Err(format!("Не является обычной папкой: {}", current.display()));
                }
            }
        }
    }
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("Не удалось открыть рабочую папку: {e}"))?;
    if !metadata_no_links(&canonical)?.is_dir() {
        return Err(format!("Не является папкой: {}", canonical.display()));
    }
    Ok(canonical)
}

pub(crate) fn exists_no_follow(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Move a staged entry without ever replacing an existing target. On Windows,
/// MoveFileW performs this check in the OS. Both paths must belong to a checked
/// operation-owned directory (the caller owns locking / transaction recovery).
pub(crate) fn move_no_replace(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn MoveFileW(existing: *const u16, new: *const u16) -> i32;
        }
        let from: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
        let to: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
        if from[..from.len() - 1].contains(&0) || to[..to.len() - 1].contains(&0) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "embedded NUL"));
        }
        // SAFETY: Both null-terminated UTF-16 paths live across the call.
        if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(windows))]
    {
        if exists_no_follow(dst)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "target already exists",
            ));
        }
        fs::rename(src, dst)
    }
}

/// Available bytes for this directory's volume, queried without changing disk state.
pub(crate) fn available_disk_bytes(path: &Path) -> Result<Option<u64>, String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDiskFreeSpaceExW(
                directory: *const u16,
                available: *mut u64,
                total: *mut u64,
                free: *mut u64,
            ) -> i32;
        }
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        if wide[..wide.len() - 1].contains(&0) {
            return Err("Invalid disk path".to_string());
        }
        let mut available = 0u64;
        // SAFETY: null-terminated path and valid output pointer; remaining optional outputs null.
        let success = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut available,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if success == 0 {
            return Err(format!(
                "Не удалось узнать свободное место: {}",
                io::Error::last_os_error()
            ));
        }
        Ok(Some(available))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(None)
    }
}

pub fn write_json_atomic<T: Serialize + ?Sized>(path: &Path, data: &T) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "Missing parent directory".to_string())?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("Failed to create directory {}: {e}", parent.display()))?;
    if exists_no_follow(path).map_err(|e| format!("Failed to inspect {}: {e}", path.display()))? {
        let metadata = metadata_no_links(path)?;
        if !metadata.is_file() {
            return Err(format!("Expected regular file: {}", path.display()));
        }
    }
    let serialized =
        serde_json::to_string_pretty(data).map_err(|e| format!("JSON serialize error: {e}"))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "Invalid output filename".to_string())?;
    // Unique temp file, same volume. Concurrent or interrupted writes never reuse a stale file.
    let tmp_path = parent.join(format!(".{name}.{}.tmp", Uuid::new_v4()));
    let mut created = false;
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| format!("Failed to create temp file {}: {e}", tmp_path.display()))?;
        created = true;
        file.write_all(serialized.as_bytes())
            .map_err(|e| format!("Failed to write temp file {}: {e}", tmp_path.display()))?;
        file.sync_all()
            .map_err(|e| format!("Failed to flush temp file {}: {e}", tmp_path.display()))?;
        drop(file);
        // Never delete the existing valid file as a fallback. Replacement is an atomic rename.
        fs::rename(&tmp_path, path)
            .map_err(|e| format!("Failed to replace {}: {e}", path.display()))
    })();
    if result.is_err() && created {
        let _ = fs::remove_file(&tmp_path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{default_minecraft_macros, BackupConfig, LaunchMode, ServerType};
    use uuid::Uuid;

    #[test]
    fn atomic_storage_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("sd_storage_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let srv_file = tmp.join("servers.json");
        let cfg_file = tmp.join("settings.json");

        let profile = ServerProfile {
            id: "s1".to_string(),
            name: "Local MC".to_string(),
            server_type: ServerType::Minecraft,
            working_dir: "E:\\MC".to_string(),
            executable_path: "E:\\MC\\server.jar".to_string(),
            java_path: None,
            launch_mode: LaunchMode::Jar,
            forge_launch: None,
            core_metadata: None,
            xms_mb: 1024,
            xmx_mb: 4096,
            use_aikar_flags: true,
            extra_args: String::new(),
            stop_command: "stop".to_string(),
            port: 25565,
            macros: default_minecraft_macros(),
            backup_config: BackupConfig::default(),
            created_at: "2026-12-10T16:30:00Z".to_string(),
        };

        save_servers(&srv_file, std::slice::from_ref(&profile)).unwrap();
        let loaded = load_servers(&srv_file).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "Local MC");
        let mut legacy = serde_json::to_value(&profile).unwrap();
        let object = legacy.as_object_mut().unwrap();
        object.remove("launchMode");
        object.remove("forgeLaunch");
        object.remove("coreMetadata");
        let old_profile: ServerProfile = serde_json::from_value(legacy).unwrap();
        assert!(matches!(old_profile.launch_mode, LaunchMode::Jar));
        assert!(old_profile.forge_launch.is_none());
        assert!(old_profile.core_metadata.is_none());

        // Replacing an existing JSON file is atomic and works on Windows.
        let mut replacement = profile.clone();
        replacement.name = "Renamed".to_string();
        save_servers(&srv_file, &[replacement]).unwrap();
        assert_eq!(load_servers(&srv_file).unwrap()[0].name, "Renamed");

        let settings = AppSettings {
            mask_external_ip: false,
        };
        save_settings(&cfg_file, &settings).unwrap();
        let loaded_cfg = load_settings(&cfg_file).unwrap();
        assert!(!loaded_cfg.mask_external_ip);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn failed_serialization_preserves_previous_json() {
        struct Broken;
        impl serde::Serialize for Broken {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("fixture error"))
            }
        }
        let tmp = std::env::temp_dir().join(format!("sd_storage_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("settings.json");
        write_json_atomic(&path, &"original").unwrap();
        let before = fs::read(&path).unwrap();
        assert!(write_json_atomic(&path, &Broken).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_dir(&tmp).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn windows_component_safety_and_no_replace_move() {
        for name in [
            "..",
            "a/b",
            "a:b",
            "a.",
            "a ",
            "CON.txt",
            "COM1.jar",
            "LPT².log",
            "NUL",
            "a\\b",
            "a?b",
        ] {
            assert!(validate_component(name).is_err(), "{name}");
        }
        assert!(validate_component("A normal.jar").is_ok());
        let tmp = std::env::temp_dir().join(format!("sd_storage_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let from = tmp.join("from");
        let to = tmp.join("to");
        fs::write(&from, b"source").unwrap();
        fs::write(&to, b"old").unwrap();
        assert!(move_no_replace(&from, &to).is_err());
        assert_eq!(fs::read(&from).unwrap(), b"source");
        assert_eq!(fs::read(&to).unwrap(), b"old");
        let _ = fs::remove_dir_all(&tmp);
    }
    #[test]
    #[cfg(windows)]
    fn rejects_raw_root_and_ancestor_junctions_before_canonicalization() {
        use std::os::windows::process::CommandExt;
        let tmp = std::env::temp_dir().join(format!("sd_junction_test_{}", Uuid::new_v4()));
        let target = tmp.join("actual");
        let nested = target.join("nested");
        let link = tmp.join("link");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("keep.txt"), b"keep").unwrap();
        let result = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:SD_FIXTURE_LINK -Target $env:SD_FIXTURE_TARGET | Out-Null"])
            .env("SD_FIXTURE_LINK", &link)
            .env("SD_FIXTURE_TARGET", &target)
            .creation_flags(0x08000000)
            .output().unwrap();
        assert!(result.status.success(), "junction fixture setup failed");
        assert!(canonical_directory_no_links(&target).is_ok());
        assert!(canonical_directory_no_links(&link).is_err());
        assert!(canonical_directory_no_links(&link.join("nested")).is_err());
        assert!(crate::backup_engine::list_backups(link.to_str().unwrap()).is_err());
        assert_eq!(fs::read(target.join("nested/keep.txt")).unwrap(), b"keep");
        // Remove the junction itself first, never recursively delete through it.
        fs::remove_dir(&link).unwrap();
        let _ = fs::remove_dir_all(&tmp);
    }
}
