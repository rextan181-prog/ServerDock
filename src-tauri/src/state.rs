use crate::models::{AppSettings, ServerProfile, ServerRuntime};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::process::ChildStdin;
use tokio::sync::{mpsc, Mutex, Notify, RwLock};

pub struct ActiveProcess {
    pub pid: u32,
    pub stdin: Mutex<Option<ChildStdin>>,
    pub stop_requested: AtomicBool,
    pub exit_notify: Arc<Notify>,
    pub force_stop: mpsc::UnboundedSender<()>,
}

pub struct AppState {
    pub servers: RwLock<Vec<ServerProfile>>,
    pub settings: RwLock<AppSettings>,
    pub runtimes: RwLock<HashMap<String, ServerRuntime>>,
    pub processes: RwLock<HashMap<String, Arc<ActiveProcess>>>,
    pub backup_locks: Mutex<HashSet<String>>,
    // Serialize mutating desktop commands and backup transactions. Long downloads
    // only hold path reservations, so existing servers can still be stopped.
    pub operation_lock: Mutex<()>,
    installing_dirs: StdMutex<HashSet<PathBuf>>,
    pub shutting_down: AtomicBool,
    pub porthole: crate::porthole::PortholeManager,
    pub monitoring: crate::monitoring::MonitoringManager,
    pub servers_file: PathBuf,
    pub settings_file: PathBuf,
}

impl AppState {
    pub fn new(
        servers: Vec<ServerProfile>,
        settings: AppSettings,
        servers_file: PathBuf,
        settings_file: PathBuf,
    ) -> Self {
        let mut runtimes = HashMap::new();
        for s in &servers {
            runtimes.insert(s.id.clone(), ServerRuntime::default());
        }
        Self {
            servers: RwLock::new(servers),
            settings: RwLock::new(settings),
            runtimes: RwLock::new(runtimes),
            processes: RwLock::new(HashMap::new()),
            backup_locks: Mutex::new(HashSet::new()),
            operation_lock: Mutex::new(()),
            installing_dirs: StdMutex::new(HashSet::new()),
            shutting_down: AtomicBool::new(false),
            porthole: crate::porthole::PortholeManager::new(
                settings_file.with_file_name("porthole.json"),
            ),
            monitoring: crate::monitoring::MonitoringManager::new(
                settings_file.with_file_name("monitoring.json"),
            ),
            servers_file,
            settings_file,
        }
    }
}

// Canonicalize existing targets and missing direct children of an existing parent.
// This resolves Windows junctions/aliases before comparison; Windows is usually
// case-insensitive, so conservative folded comparison prevents duplicate profiles.
pub fn directory_key(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err("Укажите абсолютный путь к папке сервера".into());
    }
    let canonical = if path.exists() {
        if !path.is_dir() {
            return Err("Путь сервера должен быть папкой".into());
        }
        crate::storage::canonical_directory_no_links(path)?
    } else {
        let parent = path
            .parent()
            .ok_or_else(|| "Не найдена родительская папка".to_string())?;
        let leaf = path
            .file_name()
            .ok_or_else(|| "Не указано имя папки".to_string())?;
        if !parent.is_dir() {
            return Err("Родительская папка не существует".into());
        }
        crate::storage::canonical_directory_no_links(parent)?.join(leaf)
    };
    #[cfg(windows)]
    let canonical = PathBuf::from(canonical.to_string_lossy().to_lowercase());
    Ok(canonical)
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

pub struct InstallReservation<'a> {
    state: &'a AppState,
    key: PathBuf,
}

impl Drop for InstallReservation<'_> {
    fn drop(&mut self) {
        if let Ok(mut dirs) = self.state.installing_dirs.lock() {
            dirs.remove(&self.key);
        }
    }
}

impl AppState {
    pub async fn guard_operation(&self) -> Result<tokio::sync::MutexGuard<'_, ()>, String> {
        let guard = self.operation_lock.lock().await;
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err("ServerDock завершает работу. Дождитесь остановки.".into());
        }
        Ok(guard)
    }

    // Call while holding operation_lock to prevent a simultaneous registration
    // or a new download reservation for the same folder (including descendants).
    pub async fn check_work_dir(
        &self,
        path: &Path,
        except_id: Option<&str>,
        all_profiles: bool,
    ) -> Result<(), String> {
        let key = directory_key(path)?;
        {
            let dirs = self
                .installing_dirs
                .lock()
                .map_err(|_| "Не удалось проверить загрузки")?;
            if dirs.iter().any(|d| overlaps(d, &key)) {
                return Err("В этой или вложенной папке уже выполняется установка".into());
            }
        }
        let active_ids: HashSet<String> = self.processes.read().await.keys().cloned().collect();
        let servers = self.servers.read().await;
        for profile in servers.iter() {
            if Some(profile.id.as_str()) == except_id
                || (!all_profiles && !active_ids.contains(&profile.id))
            {
                continue;
            }
            if let Ok(other) = directory_key(Path::new(&profile.working_dir)) {
                if overlaps(&other, &key) {
                    return Err(format!(
                        "Папка пересекается с каталогом сервера '{}'",
                        profile.name
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn has_active_installs(&self) -> bool {
        self.installing_dirs
            .lock()
            .map(|dirs| !dirs.is_empty())
            .unwrap_or(true)
    }

    pub async fn reserve_install(&self, path: &Path) -> Result<InstallReservation<'_>, String> {
        let _operation = self.guard_operation().await?;
        self.check_work_dir(path, None, true).await?;
        if path.is_dir() {
            crate::backup_engine::ensure_no_pending_restore(&path.to_string_lossy())?;
            crate::profile_templates::ensure_no_pending_world_clone(&path.to_string_lossy())?;
            crate::process_manager::ensure_no_pending_modpack_update(&path.to_string_lossy())?;
        }
        let key = directory_key(path)?;
        let mut dirs = self
            .installing_dirs
            .lock()
            .map_err(|_| "Не удалось зарезервировать папку")?;
        if dirs.iter().any(|d| overlaps(d, &key)) {
            return Err("Папка уже используется для загрузки".into());
        }
        dirs.insert(key.clone());
        Ok(InstallReservation { state: self, key })
    }
}
