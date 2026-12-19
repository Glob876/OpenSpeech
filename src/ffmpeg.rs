#[cfg(any(has_embedded_ffmpeg, unix, test))]
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(any(has_embedded_ffmpeg, test))]
use std::path::Component;

use crate::huggingface::openspeech_data_dir;
#[cfg(has_embedded_ffmpeg)]
use crate::logger;

#[cfg(target_os = "windows")]
const FFMPEG_BINARY_NAME: &str = "ffmpeg.exe";
#[cfg(not(target_os = "windows"))]
const FFMPEG_BINARY_NAME: &str = "ffmpeg";

#[cfg(has_embedded_ffmpeg)]
const BUNDLE_MARKER_FILENAME: &str = ".bundle_id";

#[cfg(has_embedded_ffmpeg)]
const EMBEDDED_FFMPEG_ARCHIVE: &[u8] = include_bytes!(env!("OPENSPEECH_EMBEDDED_FFMPEG_PATH"));
#[cfg(has_embedded_ffmpeg)]
const EMBEDDED_FFMPEG_ID: &str = env!("OPENSPEECH_EMBEDDED_FFMPEG_ID");

fn embedded_install_dir() -> Option<PathBuf> {
    let data_dir = openspeech_data_dir()?;
    Some(data_dir.join("ffmpeg"))
}

pub fn has_embedded_ffmpeg_bundle() -> bool {
    cfg!(has_embedded_ffmpeg)
}

pub fn ensure_ffmpeg_binary() -> Result<PathBuf, String> {
    #[cfg(has_embedded_ffmpeg)]
    {
        if let Some(binary_path) = find_valid_embedded_binary() {
            return Ok(binary_path);
        }
        return extract_embedded_ffmpeg_bundle();
    }

    #[cfg(not(has_embedded_ffmpeg))]
    {
        if let Some(binary_path) = find_existing_ffmpeg_binary() {
            return Ok(binary_path);
        }
        let message = format!(
            "Для экспорта в этот формат требуется ffmpeg ({FFMPEG_BINARY_NAME}). \
             Установите ffmpeg в систему, положите его рядом с программой или соберите \
             OpenSpeech со встроенным бандлом (vendor/ffmpeg/)."
        );
        Err(message)
    }
}

#[cfg(has_embedded_ffmpeg)]
fn find_valid_embedded_binary() -> Option<PathBuf> {
    let install_dir = embedded_install_dir()?;
    let marker_path = install_dir.join(BUNDLE_MARKER_FILENAME);
    let stored_id = fs::read_to_string(marker_path).ok()?;
    if stored_id.trim() != EMBEDDED_FFMPEG_ID {
        return None;
    }
    find_binary_inside_dir(&install_dir)
}

#[cfg(has_embedded_ffmpeg)]
fn extract_embedded_ffmpeg_bundle() -> Result<PathBuf, String> {
    let install_dir = embedded_install_dir()
        .ok_or_else(|| "Не удалось определить папку данных пользователя для ffmpeg".to_string())?;

    logger::info(format!(
        "Распаковка встроенного бандла ffmpeg ({} Б) в {}",
        EMBEDDED_FFMPEG_ARCHIVE.len(),
        install_dir.display()
    ));

    if install_dir.exists() {
        let _ = fs::remove_dir_all(&install_dir);
    }
    fs::create_dir_all(&install_dir)
        .map_err(|error| format!("Не удалось создать папку для встроенного ffmpeg: {error}"))?;

    extract_archive_bytes(EMBEDDED_FFMPEG_ARCHIVE, &install_dir)?;

    let binary_path = find_binary_inside_dir(&install_dir).ok_or_else(|| {
        format!("Внутри встроенного бандла не найден исполняемый файл {FFMPEG_BINARY_NAME}")
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = fs::metadata(&binary_path) {
            let mut permissions = metadata.permissions();
            permissions.set_mode(0o755);
            let _ = fs::set_permissions(&binary_path, permissions);
        }
    }

    let marker_path = install_dir.join(BUNDLE_MARKER_FILENAME);
    fs::write(&marker_path, EMBEDDED_FFMPEG_ID)
        .map_err(|error| format!("Не удалось записать маркер версии ffmpeg: {error}"))?;

    logger::info(format!(
        "Встроенный ffmpeg успешно распакован: {}",
        binary_path.display()
    ));
    Ok(binary_path)
}

#[cfg(all(has_embedded_ffmpeg, not(embedded_ffmpeg_is_zip)))]
fn extract_archive_bytes(archive_bytes: &[u8], destination_dir: &Path) -> Result<(), String> {
    use flate2::read::GzDecoder;
    use std::io::Cursor;
    use tar::Archive;

    let cursor = Cursor::new(archive_bytes);
    let gz_decoder = GzDecoder::new(cursor);
    let mut tar_archive = Archive::new(gz_decoder);

    let entries = tar_archive
        .entries()
        .map_err(|error| format!("Ошибка чтения tar.gz бандла ffmpeg: {error}"))?;

    for entry_result in entries {
        let mut entry = entry_result
            .map_err(|error| format!("Ошибка записи в tar.gz бандле ffmpeg: {error}"))?;
        let entry_path = entry
            .path()
            .map_err(|error| format!("Некорректный путь в tar.gz бандле ffmpeg: {error}"))?
            .into_owned();

        if !is_safe_relative_path(&entry_path) {
            continue;
        }
        if entry_path
            .components()
            .all(|component| matches!(component, Component::CurDir))
        {
            continue;
        }

        let target_path = destination_dir.join(&entry_path);
        if let Some(parent_dir) = target_path.parent() {
            fs::create_dir_all(parent_dir)
                .map_err(|error| format!("Не удалось создать подпапку ffmpeg: {error}"))?;
        }

        entry
            .unpack(&target_path)
            .map_err(|error| format!("Не удалось распаковать файл ffmpeg: {error}"))?;
    }

    Ok(())
}

#[cfg(all(has_embedded_ffmpeg, embedded_ffmpeg_is_zip, target_os = "windows"))]
fn extract_archive_bytes(archive_bytes: &[u8], destination_dir: &Path) -> Result<(), String> {
    use std::io::Cursor;

    let cursor = Cursor::new(archive_bytes);
    let mut zip_archive = zip::ZipArchive::new(cursor)
        .map_err(|error| format!("Ошибка чтения ZIP-бандла ffmpeg: {error}"))?;

    for index in 0..zip_archive.len() {
        let mut zip_entry = zip_archive
            .by_index(index)
            .map_err(|error| format!("Ошибка чтения элемента ZIP-бандла ffmpeg: {error}"))?;

        let Some(relative_path) = zip_entry.enclosed_name().map(|path| path.to_path_buf()) else {
            continue;
        };

        if !is_safe_relative_path(&relative_path) {
            continue;
        }

        let target_path = destination_dir.join(&relative_path);
        if zip_entry.is_dir() {
            fs::create_dir_all(&target_path)
                .map_err(|error| format!("Не удалось создать папку ffmpeg: {error}"))?;
            continue;
        }

        if let Some(parent_dir) = target_path.parent() {
            fs::create_dir_all(parent_dir)
                .map_err(|error| format!("Не удалось создать подпапку ffmpeg: {error}"))?;
        }

        let mut output_file = fs::File::create(&target_path)
            .map_err(|error| format!("Не удалось создать файл ffmpeg: {error}"))?;
        std::io::copy(&mut zip_entry, &mut output_file)
            .map_err(|error| format!("Не удалось распаковать файл ffmpeg: {error}"))?;
    }

    Ok(())
}

#[cfg(all(has_embedded_ffmpeg, embedded_ffmpeg_is_zip, not(target_os = "windows")))]
fn extract_archive_bytes(_archive_bytes: &[u8], _destination_dir: &Path) -> Result<(), String> {
    Err("ZIP-бандл ffmpeg поддерживается только на Windows; для Linux/macOS используйте .tar.gz".to_string())
}

pub fn find_existing_ffmpeg_binary() -> Option<PathBuf> {
    if let Ok(override_path) = std::env::var("OPENSPEECH_FFMPEG_BIN") {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if is_runnable_binary(&candidate) {
                return Some(candidate);
            }
        }
    }

    if let Some(install_dir) = embedded_install_dir() {
        if let Some(binary_path) = find_binary_inside_dir(&install_dir) {
            if is_runnable_binary(&binary_path) {
                return Some(binary_path);
            }
        }
    }

    if let Ok(current_exe) = std::env::current_exe() {
        if let Some(exe_dir) = current_exe.parent() {
            let beside_candidates = [
                exe_dir.join(FFMPEG_BINARY_NAME),
                exe_dir.join("ffmpeg").join(FFMPEG_BINARY_NAME),
                exe_dir
                    .join("ffmpeg")
                    .join("bin")
                    .join(FFMPEG_BINARY_NAME),
            ];
            for candidate in beside_candidates {
                if is_runnable_binary(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path_var) {
            let candidate = directory.join(FFMPEG_BINARY_NAME);
            if is_runnable_binary(&candidate) {
                return Some(candidate);
            }
        }
    }

    None
}

fn find_binary_inside_dir(root_dir: &Path) -> Option<PathBuf> {
    let direct_candidates = [
        root_dir.join(FFMPEG_BINARY_NAME),
        root_dir.join("bin").join(FFMPEG_BINARY_NAME),
        root_dir.join("ffmpeg").join(FFMPEG_BINARY_NAME),
        root_dir
            .join("ffmpeg")
            .join("bin")
            .join(FFMPEG_BINARY_NAME),
    ];

    for candidate in direct_candidates {
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

fn is_runnable_binary(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(metadata) = fs::metadata(path) else {
            return false;
        };
        let mode = metadata.permissions().mode();
        return (mode & 0o111) != 0;
    }

    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(any(has_embedded_ffmpeg, test))]
fn is_safe_relative_path(path: &Path) -> bool {
    if path.as_os_str().is_empty() || path.is_absolute() {
        return false;
    }

    for component in path.components() {
        match component {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
            Component::CurDir | Component::Normal(_) => {}
        }
    }

    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_relative_path_rejects_traversal() {
        assert!(is_safe_relative_path(Path::new("bin/ffmpeg.exe")));
        assert!(is_safe_relative_path(Path::new("ffmpeg")));
        assert!(!is_safe_relative_path(Path::new("../escape")));
        assert!(!is_safe_relative_path(Path::new("/usr/bin/ffmpeg")));
    }

    #[test]
    fn find_binary_inside_dir_checks_bin_subdir() {
        let unique_suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let temp_root = std::env::temp_dir().join(format!("openspeech_ffmpeg_test_{unique_suffix}"));
        let bin_dir = temp_root.join("bin");
        fs::create_dir_all(&bin_dir).expect("create bin dir");
        let binary_path = bin_dir.join(FFMPEG_BINARY_NAME);
        fs::write(&binary_path, b"stub").expect("write stub");

        let found = find_binary_inside_dir(&temp_root);
        assert_eq!(found, Some(binary_path));

        let _ = fs::remove_dir_all(&temp_root);
    }
}
