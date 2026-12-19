use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use chrono::Local;

const LOG_FILE_NAME: &str = "openspeech.log";
const OLD_LOG_FILE_NAME: &str = "openspeech.old.log";
const MAX_LOG_SIZE_BYTES: u64 = 5 * 1024 * 1024;

struct LoggerState {
    log_dir: PathBuf,
    log_file_path: PathBuf,
    file: Option<File>,
}

static LOGGER_STATE: OnceLock<Mutex<LoggerState>> = OnceLock::new();

pub fn openspeech_logs_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        for env_name in ["LOCALAPPDATA", "APPDATA"] {
            if let Ok(base_dir) = std::env::var(env_name) {
                let trimmed = base_dir.trim();
                if !trimmed.is_empty() {
                    let logs_dir = PathBuf::from(trimmed).join("openspeech").join("logs");
                    return Some(logs_dir);
                }
            }
        }

        let user_profile = std::env::var("USERPROFILE").ok()?;
        let trimmed_profile = user_profile.trim();
        if trimmed_profile.is_empty() {
            return None;
        }
        let fallback_dir = PathBuf::from(trimmed_profile)
            .join("AppData")
            .join("Local")
            .join("openspeech")
            .join("logs");
        return Some(fallback_dir);
    }

    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME").ok()?;
        let trimmed_home = home.trim();
        if trimmed_home.is_empty() {
            return None;
        }
        let logs_dir = PathBuf::from(trimmed_home)
            .join("Library")
            .join("Logs")
            .join("OpenSpeech");
        return Some(logs_dir);
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        if let Ok(xdg_state) = std::env::var("XDG_STATE_HOME") {
            let trimmed = xdg_state.trim();
            if !trimmed.is_empty() {
                let logs_dir = PathBuf::from(trimmed).join("openspeech").join("logs");
                return Some(logs_dir);
            }
        }

        let home = std::env::var("HOME").ok()?;
        let trimmed_home = home.trim();
        if trimmed_home.is_empty() {
            return None;
        }
        let fallback_dir = PathBuf::from(trimmed_home)
            .join(".local")
            .join("state")
            .join("openspeech")
            .join("logs");
        Some(fallback_dir)
    }
}

pub fn init() -> Option<PathBuf> {
    let logs_dir = openspeech_logs_dir()?;
    let log_file_path = logs_dir.join(LOG_FILE_NAME);

    let file = open_log_file_with_rotation(&logs_dir, &log_file_path).ok();
    let initial_state = LoggerState {
        log_dir: logs_dir.clone(),
        log_file_path: log_file_path.clone(),
        file,
    };

    let _ = LOGGER_STATE.set(Mutex::new(initial_state));

    if let Some(mutex) = LOGGER_STATE.get() {
        if let Ok(state) = mutex.lock() {
            if state.file.is_some() {
                return Some(state.log_file_path.clone());
            }
        }
    }

    Some(log_file_path)
}

pub fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        let message = panic_info.to_string();
        error(format!("PANIC: {message}"));
        default_hook(panic_info);
    }));
}

pub fn log_file_path() -> Option<PathBuf> {
    if let Some(mutex) = LOGGER_STATE.get() {
        if let Ok(state) = mutex.lock() {
            return Some(state.log_file_path.clone());
        }
    }
    openspeech_logs_dir().map(|dir| dir.join(LOG_FILE_NAME))
}

pub fn log_dir_path() -> Option<PathBuf> {
    if let Some(mutex) = LOGGER_STATE.get() {
        if let Ok(state) = mutex.lock() {
            return Some(state.log_dir.clone());
        }
    }
    openspeech_logs_dir()
}

pub fn info(message: impl AsRef<str>) {
    write_entry("INFO", message.as_ref());
}

pub fn warn(message: impl AsRef<str>) {
    write_entry("WARN", message.as_ref());
}

pub fn error(message: impl AsRef<str>) {
    write_entry("ERROR", message.as_ref());
}

pub fn open_logs_dir() -> Result<PathBuf, String> {
    let logs_dir = log_dir_path()
        .ok_or_else(|| "Не удалось определить папку логов для текущей системы".to_string())?;

    fs::create_dir_all(&logs_dir)
        .map_err(|err| format!("Не удалось создать папку логов ({}): {err}", logs_dir.display()))?;

    info(format!("Открытие папки логов: {}", logs_dir.display()));

    let spawn_result = spawn_file_manager(&logs_dir);
    if let Err(err) = spawn_result {
        let message = format!(
            "Не удалось открыть папку логов ({}): {err}",
            logs_dir.display()
        );
        error(&message);
        return Err(message);
    }

    Ok(logs_dir)
}

fn spawn_file_manager(dir_path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        Command::new("explorer").arg(dir_path).spawn()?;
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(dir_path).spawn()?;
        return Ok(());
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(dir_path).spawn()?;
        Ok(())
    }
}

fn open_log_file_with_rotation(logs_dir: &Path, log_file_path: &Path) -> std::io::Result<File> {
    fs::create_dir_all(logs_dir)?;

    if let Ok(metadata) = fs::metadata(log_file_path) {
        if metadata.len() >= MAX_LOG_SIZE_BYTES {
            let old_log_path = logs_dir.join(OLD_LOG_FILE_NAME);
            let _ = fs::remove_file(&old_log_path);
            let _ = fs::rename(log_file_path, &old_log_path);
        }
    }

    OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_file_path)
}

fn write_entry(level: &str, message: &str) {
    let timestamp = Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    let single_line = message.replace('\r', "");
    let formatted_line = format!("[{timestamp}] [{level}] {single_line}\n");

    let Some(mutex) = LOGGER_STATE.get() else {
        eprint!("{formatted_line}");
        return;
    };

    let Ok(mut state) = mutex.lock() else {
        eprint!("{formatted_line}");
        return;
    };

    if state.file.is_none() {
        let reopened = open_log_file_with_rotation(&state.log_dir, &state.log_file_path).ok();
        state.file = reopened;
    }

    if let Some(file) = &mut state.file {
        let write_result = file.write_all(formatted_line.as_bytes());
        if write_result.is_ok() {
            let _ = file.flush();
        } else {
            state.file = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_dir_resolves_to_openspeech_path() {
        let path = openspeech_logs_dir().expect("logs dir should resolve on test platform");
        let path_text = path.to_string_lossy().to_lowercase();
        assert!(path_text.contains("openspeech"));
        assert!(path_text.contains("logs"));
    }

    #[test]
    fn rotation_and_append_work_in_temp_dir() {
        let unique_suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let temp_dir = std::env::temp_dir().join(format!("openspeech_logger_test_{unique_suffix}"));
        let log_path = temp_dir.join(LOG_FILE_NAME);

        let mut file = open_log_file_with_rotation(&temp_dir, &log_path)
            .expect("should create temp log file");
        file.write_all(b"hello log\n").expect("should write log");
        file.flush().expect("should flush log");
        drop(file);

        let content = fs::read_to_string(&log_path).expect("should read log back");
        assert!(content.contains("hello log"));

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
