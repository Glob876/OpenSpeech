pub mod audio;
pub mod espeak;
pub mod ffmpeg;
pub mod huggingface;
pub mod logger;
pub mod tts;

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Добавляет расширение `expected_extension`, если у пути оно ещё не указано.
pub fn ensure_file_extension(path: PathBuf, expected_extension: &str) -> PathBuf {
    if path.extension().is_some() {
        return path;
    }

    let mut updated = path;
    updated.set_extension(expected_extension);
    updated
}

/// Записывает аудиоданные на диск, сбрасывает буферы и проверяет совпадение размера.
pub fn write_audio_file_verified(path: &Path, bytes: &[u8]) -> Result<u64, String> {
    if bytes.is_empty() {
        return Err("Попытка сохранить пустой файл (0 Б) остановлена".to_string());
    }

    if let Some(parent_dir) = path.parent() {
        if !parent_dir.as_os_str().is_empty() && !parent_dir.exists() {
            fs::create_dir_all(parent_dir)
                .map_err(|error| format!("Не удалось создать папку для файла: {error}"))?;
        }
    }

    let mut file = File::create(path)
        .map_err(|error| format!("Не удалось создать файл: {error}"))?;
    file.write_all(bytes)
        .map_err(|error| format!("Не удалось записать данные в файл: {error}"))?;
    file.flush()
        .map_err(|error| format!("Не удалось сбросить буфер записи файла: {error}"))?;
    file.sync_all()
        .map_err(|error| format!("Не удалось синхронизировать файл на диске: {error}"))?;
    drop(file);

    let metadata = fs::metadata(path)
        .map_err(|error| format!("Не удалось проверить сохранённый файл: {error}"))?;
    let expected_size = bytes.len() as u64;
    let actual_size = metadata.len();
    if actual_size == 0 || actual_size != expected_size {
        return Err(format!(
            "Проверка размера файла не пройдена: записано {actual_size} Б вместо {expected_size} Б"
        ));
    }

    Ok(actual_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_file_extension_appends_only_when_missing() {
        assert_eq!(
            ensure_file_extension(PathBuf::from("voice_output"), "opus"),
            PathBuf::from("voice_output.opus")
        );
        assert_eq!(
            ensure_file_extension(PathBuf::from("voice_output.wav"), "opus"),
            PathBuf::from("voice_output.wav")
        );
    }

    #[test]
    fn write_audio_file_verified_rejects_empty_and_persists_bytes() {
        let unique_suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let temp_path =
            std::env::temp_dir().join(format!("openspeech_write_test_{unique_suffix}.bin"));

        assert!(write_audio_file_verified(&temp_path, &[]).is_err());
        assert!(!temp_path.exists());

        let payload = b"RIFFtestWAVEdata1234";
        let written =
            write_audio_file_verified(&temp_path, payload).expect("verified write should succeed");
        assert_eq!(written, payload.len() as u64);
        assert_eq!(fs::read(&temp_path).expect("read back"), payload);

        let _ = fs::remove_file(&temp_path);
    }
}
