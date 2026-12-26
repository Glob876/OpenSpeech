use std::collections::HashSet;
use std::fs;
use std::io::Write;
#[cfg(any(has_embedded_espeak, test))]
use std::path::Component;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::huggingface::openspeech_data_dir;
use crate::logger;
use crate::tts::{TtsProvider, VoiceInfo};

#[cfg(target_os = "windows")]
const ESPEAK_BINARY_NAME: &str = "espeak-ng.exe";
#[cfg(not(target_os = "windows"))]
const ESPEAK_BINARY_NAME: &str = "espeak-ng";

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(has_embedded_espeak)]
const BUNDLE_MARKER_FILENAME: &str = ".bundle_id";

#[cfg(has_embedded_espeak)]
const EMBEDDED_ESPEAK_ARCHIVE: &[u8] = include_bytes!(env!("OPENSPEECH_EMBEDDED_ESPEAK_PATH"));
#[cfg(has_embedded_espeak)]
const EMBEDDED_ESPEAK_ID: &str = env!("OPENSPEECH_EMBEDDED_ESPEAK_ID");

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct EspeakRuntime {
    pub binary_path: PathBuf,
    pub data_parent_dir: Option<PathBuf>,
}

fn embedded_install_dir() -> Option<PathBuf> {
    let data_dir = openspeech_data_dir()?;
    Some(data_dir.join("espeak-ng"))
}

pub fn ensure_espeak_runtime() -> Result<EspeakRuntime, String> {
    #[cfg(has_embedded_espeak)]
    {
        if let Some(runtime) = find_valid_embedded_runtime() {
            return Ok(runtime);
        }
        return extract_embedded_espeak_bundle();
    }

    #[cfg(not(has_embedded_espeak))]
    {
        if let Some(runtime) = find_existing_espeak_runtime() {
            return Ok(runtime);
        }
        let message = format!(
            "Движок eSpeak NG не найден. Соберите OpenSpeech со встроенным бандлом \
             (vendor/espeak-ng/) или установите espeak-ng ({ESPEAK_BINARY_NAME}) в систему \
             либо рядом с исполняемым файлом."
        );
        Err(message)
    }
}

#[cfg(has_embedded_espeak)]
fn find_valid_embedded_runtime() -> Option<EspeakRuntime> {
    let install_dir = embedded_install_dir()?;
    let marker_path = install_dir.join(BUNDLE_MARKER_FILENAME);
    let stored_id = fs::read_to_string(marker_path).ok()?;
    if stored_id.trim() != EMBEDDED_ESPEAK_ID {
        return None;
    }
    let binary_path = find_binary_inside_dir(&install_dir)?;
    let data_parent_dir = resolve_data_parent_dir(&binary_path);
    Some(EspeakRuntime {
        binary_path,
        data_parent_dir,
    })
}

#[cfg(has_embedded_espeak)]
fn extract_embedded_espeak_bundle() -> Result<EspeakRuntime, String> {
    let install_dir = embedded_install_dir().ok_or_else(|| {
        "Не удалось определить папку данных пользователя для eSpeak NG".to_string()
    })?;

    if install_dir.exists() {
        let _ = fs::remove_dir_all(&install_dir);
    }
    fs::create_dir_all(&install_dir)
        .map_err(|error| format!("Не удалось создать папку для встроенного eSpeak NG: {error}"))?;

    extract_archive_bytes(EMBEDDED_ESPEAK_ARCHIVE, &install_dir)?;

    let binary_path = find_binary_inside_dir(&install_dir).ok_or_else(|| {
        format!("Внутри встроенного бандла не найден исполняемый файл {ESPEAK_BINARY_NAME}")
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
    fs::write(&marker_path, EMBEDDED_ESPEAK_ID)
        .map_err(|error| format!("Не удалось записать маркер версии eSpeak NG: {error}"))?;

    let data_parent_dir = resolve_data_parent_dir(&binary_path);
    Ok(EspeakRuntime {
        binary_path,
        data_parent_dir,
    })
}

#[cfg(all(has_embedded_espeak, not(embedded_espeak_is_zip)))]
fn extract_archive_bytes(archive_bytes: &[u8], destination_dir: &Path) -> Result<(), String> {
    use flate2::read::GzDecoder;
    use std::io::Cursor;
    use tar::Archive;

    let cursor = Cursor::new(archive_bytes);
    let gz_decoder = GzDecoder::new(cursor);
    let mut tar_archive = Archive::new(gz_decoder);

    let entries = tar_archive
        .entries()
        .map_err(|error| format!("Ошибка чтения tar.gz бандла eSpeak NG: {error}"))?;

    for entry_result in entries {
        let mut entry = entry_result
            .map_err(|error| format!("Ошибка записи в tar.gz бандле eSpeak NG: {error}"))?;
        let entry_path = entry
            .path()
            .map_err(|error| format!("Некорректный путь в tar.gz бандле eSpeak NG: {error}"))?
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
                .map_err(|error| format!("Не удалось создать подпапку eSpeak NG: {error}"))?;
        }

        entry
            .unpack(&target_path)
            .map_err(|error| format!("Не удалось распаковать файл eSpeak NG: {error}"))?;
    }

    Ok(())
}

#[cfg(all(has_embedded_espeak, embedded_espeak_is_zip, target_os = "windows"))]
fn extract_archive_bytes(archive_bytes: &[u8], destination_dir: &Path) -> Result<(), String> {
    use std::io::Cursor;

    let cursor = Cursor::new(archive_bytes);
    let mut zip_archive = zip::ZipArchive::new(cursor)
        .map_err(|error| format!("Ошибка чтения ZIP-бандла eSpeak NG: {error}"))?;

    for index in 0..zip_archive.len() {
        let mut zip_entry = zip_archive
            .by_index(index)
            .map_err(|error| format!("Ошибка чтения элемента ZIP-бандла: {error}"))?;

        let Some(relative_path) = zip_entry.enclosed_name().map(|path| path.to_path_buf()) else {
            continue;
        };

        if !is_safe_relative_path(&relative_path) {
            continue;
        }

        let target_path = destination_dir.join(&relative_path);
        if zip_entry.is_dir() {
            fs::create_dir_all(&target_path)
                .map_err(|error| format!("Не удалось создать папку eSpeak NG: {error}"))?;
            continue;
        }

        if let Some(parent_dir) = target_path.parent() {
            fs::create_dir_all(parent_dir)
                .map_err(|error| format!("Не удалось создать подпапку eSpeak NG: {error}"))?;
        }

        let mut output_file = fs::File::create(&target_path)
            .map_err(|error| format!("Не удалось создать файл eSpeak NG: {error}"))?;
        std::io::copy(&mut zip_entry, &mut output_file)
            .map_err(|error| format!("Не удалось распаковать файл eSpeak NG: {error}"))?;
    }

    Ok(())
}

#[cfg(all(
    has_embedded_espeak,
    embedded_espeak_is_zip,
    not(target_os = "windows")
))]
fn extract_archive_bytes(_archive_bytes: &[u8], _destination_dir: &Path) -> Result<(), String> {
    Err(
        "ZIP-бандл eSpeak NG поддерживается только на Windows; для Linux используйте .tar.gz"
            .to_string(),
    )
}

pub fn find_existing_espeak_runtime() -> Option<EspeakRuntime> {
    if let Ok(override_path) = std::env::var("OPENSPEECH_ESPEAK_BIN") {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if is_runnable_binary(&candidate) {
                let data_parent_dir = resolve_data_parent_dir(&candidate);
                return Some(EspeakRuntime {
                    binary_path: candidate,
                    data_parent_dir,
                });
            }
        }
    }

    if let Some(install_dir) = embedded_install_dir()
        && let Some(binary_path) = find_binary_inside_dir(&install_dir)
    {
        let data_parent_dir = resolve_data_parent_dir(&binary_path);
        return Some(EspeakRuntime {
            binary_path,
            data_parent_dir,
        });
    }

    if let Ok(current_exe) = std::env::current_exe()
        && let Some(exe_dir) = current_exe.parent()
    {
        let beside_candidates = [
            exe_dir.join(ESPEAK_BINARY_NAME),
            exe_dir.join("espeak-ng").join(ESPEAK_BINARY_NAME),
            exe_dir
                .join("espeak-ng")
                .join("bin")
                .join(ESPEAK_BINARY_NAME),
        ];
        for candidate in beside_candidates {
            if is_runnable_binary(&candidate) {
                let data_parent_dir = resolve_data_parent_dir(&candidate);
                return Some(EspeakRuntime {
                    binary_path: candidate,
                    data_parent_dir,
                });
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        let standard_windows_paths = [
            PathBuf::from(r"C:\Program Files\eSpeak NG\espeak-ng.exe"),
            PathBuf::from(r"C:\Program Files (x86)\eSpeak NG\espeak-ng.exe"),
        ];
        for candidate in standard_windows_paths {
            if is_runnable_binary(&candidate) {
                let data_parent_dir = resolve_data_parent_dir(&candidate);
                return Some(EspeakRuntime {
                    binary_path: candidate,
                    data_parent_dir,
                });
            }
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path_var) {
            let candidate = directory.join(ESPEAK_BINARY_NAME);
            if is_runnable_binary(&candidate) {
                let data_parent_dir = resolve_data_parent_dir(&candidate);
                return Some(EspeakRuntime {
                    binary_path: candidate,
                    data_parent_dir,
                });
            }
        }
    }

    if let Some(data_dir) = openspeech_data_dir() {
        let piper_espeak = data_dir
            .join("piper")
            .join("piper")
            .join(ESPEAK_BINARY_NAME);
        if is_runnable_binary(&piper_espeak) {
            let data_parent_dir = resolve_data_parent_dir(&piper_espeak);
            return Some(EspeakRuntime {
                binary_path: piper_espeak,
                data_parent_dir,
            });
        }
    }

    None
}

fn find_binary_inside_dir(root_dir: &Path) -> Option<PathBuf> {
    let direct_candidates = [
        root_dir.join(ESPEAK_BINARY_NAME),
        root_dir.join("bin").join(ESPEAK_BINARY_NAME),
        root_dir.join("espeak-ng").join(ESPEAK_BINARY_NAME),
        root_dir
            .join("espeak-ng")
            .join("bin")
            .join(ESPEAK_BINARY_NAME),
    ];

    direct_candidates
        .into_iter()
        .find(|candidate| candidate.is_file())
}

fn is_runnable_binary(path: &Path) -> bool {
    #[cfg(unix)]
    {
        if !path.is_file() {
            return false;
        }

        use std::os::unix::fs::PermissionsExt;
        let Ok(metadata) = fs::metadata(path) else {
            return false;
        };
        let mode = metadata.permissions().mode();
        (mode & 0o111) != 0
    }

    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn resolve_data_parent_dir(binary_path: &Path) -> Option<PathBuf> {
    let mut candidate_parents: Vec<PathBuf> = Vec::new();

    if let Some(binary_dir) = binary_path.parent() {
        candidate_parents.push(binary_dir.to_path_buf());
        if let Some(parent_dir) = binary_dir.parent() {
            candidate_parents.push(parent_dir.to_path_buf());
            candidate_parents.push(parent_dir.join("share"));
        }
    }

    if let Some(install_dir) = embedded_install_dir() {
        candidate_parents.push(install_dir.clone());
        candidate_parents.push(install_dir.join("espeak-ng"));
        candidate_parents.push(install_dir.join("share"));
    }

    if let Some(data_dir) = openspeech_data_dir() {
        let piper_dir = data_dir.join("piper").join("piper");
        candidate_parents.push(piper_dir);
    }

    for parent_dir in candidate_parents {
        let data_dir = parent_dir.join("espeak-ng-data");
        if data_dir.is_dir() {
            return Some(parent_dir);
        }
    }

    None
}

pub fn load_espeak_voices() -> Vec<VoiceInfo> {
    if let Some(runtime) = find_existing_espeak_runtime()
        && let Ok(system_voices) = query_voices_from_binary(&runtime)
        && !system_voices.is_empty()
    {
        return system_voices;
    }

    builtin_espeak_voices()
}

fn query_voices_from_binary(runtime: &EspeakRuntime) -> Result<Vec<VoiceInfo>, String> {
    let mut command = build_espeak_command(runtime);
    command
        .arg("--voices")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let output = command
        .output()
        .map_err(|error| format!("Не удалось получить список голосов eSpeak NG: {error}"))?;

    if !output.status.success() {
        let stderr_text = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "Команда espeak-ng --voices завершилась с ошибкой: {}",
            stderr_text.trim()
        ));
    }

    let stdout_text = String::from_utf8_lossy(&output.stdout);
    let mut voices = parse_espeak_voices_output(&stdout_text);
    append_popular_russian_variants(&mut voices);
    Ok(voices)
}

fn parse_espeak_voices_output(stdout_text: &str) -> Vec<VoiceInfo> {
    let mut voices = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    for raw_line in stdout_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("Pty ") {
            continue;
        }

        let columns: Vec<&str> = line.split_whitespace().collect();
        if columns.len() < 4 {
            continue;
        }

        let language_code = columns[1];
        if language_code.eq_ignore_ascii_case("variant") {
            continue;
        }

        let age_gender = columns[2];
        let raw_name = columns[3];
        let voice_id = language_code.to_string();

        if !seen_ids.insert(voice_id.clone()) {
            continue;
        }

        let gender = parse_espeak_gender(age_gender);
        let display_name = raw_name.replace('_', " ");
        let (lang_name, accent_name, flag_code) = map_espeak_language(language_code);

        voices.push(VoiceInfo {
            vid: voice_id,
            name: display_name,
            flag: flag_code,
            lang: lang_name,
            accent: accent_name,
            gender,
            provider: TtsProvider::EspeakNg,
        });
    }

    voices
}

fn append_popular_russian_variants(voices: &mut Vec<VoiceInfo>) {
    let has_russian_base = voices.iter().any(|voice| voice.vid == "ru");
    if !has_russian_base {
        return;
    }

    let variants = [
        ("ru+m3", "Russian (мужской мягкий)", "M"),
        ("ru+f3", "Russian (женский)", "F"),
        ("ru+f4", "Russian (женский высокий)", "F"),
        ("ru+whisper", "Russian (шёпот)", ""),
    ];

    for (vid, name, gender) in variants {
        if voices.iter().any(|voice| voice.vid == vid) {
            continue;
        }
        voices.push(VoiceInfo {
            vid: vid.to_string(),
            name: name.to_string(),
            flag: "RU".to_string(),
            lang: "Russian".to_string(),
            accent: String::new(),
            gender: gender.to_string(),
            provider: TtsProvider::EspeakNg,
        });
    }
}

fn builtin_espeak_voices() -> Vec<VoiceInfo> {
    let entries = [
        ("ru", "Russian", "RU", "Russian", "", "M"),
        (
            "ru+m3",
            "Russian (мужской мягкий)",
            "RU",
            "Russian",
            "",
            "M",
        ),
        ("ru+f3", "Russian (женский)", "RU", "Russian", "", "F"),
        ("ru+whisper", "Russian (шёпот)", "RU", "Russian", "", ""),
        ("en-us", "English (US)", "US", "English", "American", "M"),
        ("en-gb", "English (UK)", "GB", "English", "British", "M"),
        ("uk", "Ukrainian", "UA", "Ukrainian", "", "M"),
        ("de", "German", "DE", "German", "", "M"),
        ("fr", "French", "FR", "French", "", "M"),
        ("es", "Spanish", "ES", "Spanish", "", "M"),
        ("it", "Italian", "IT", "Italian", "", "M"),
        ("pl", "Polish", "PL", "Polish", "", "M"),
        ("tr", "Turkish", "TR", "Turkish", "", "M"),
        ("ja", "Japanese", "JP", "Japanese", "", "M"),
        (
            "cmn",
            "Chinese (Mandarin)",
            "CN",
            "Chinese",
            "Mandarin",
            "M",
        ),
    ];

    entries
        .into_iter()
        .map(|(vid, name, flag, lang, accent, gender)| VoiceInfo {
            vid: vid.to_string(),
            name: name.to_string(),
            flag: flag.to_string(),
            lang: lang.to_string(),
            accent: accent.to_string(),
            gender: gender.to_string(),
            provider: TtsProvider::EspeakNg,
        })
        .collect()
}

fn parse_espeak_gender(age_gender: &str) -> String {
    if age_gender.ends_with("/F") || age_gender.ends_with("/f") {
        return "F".to_string();
    }
    if age_gender.ends_with("/M") || age_gender.ends_with("/m") {
        return "M".to_string();
    }
    String::new()
}

fn map_espeak_language(language_code: &str) -> (String, String, String) {
    let lower = language_code.to_lowercase();
    let base_code = lower.split(['-', '+']).next().unwrap_or(lower.as_str());

    if lower.starts_with("en-us") {
        return (
            "English".to_string(),
            "American".to_string(),
            "US".to_string(),
        );
    }
    if lower.starts_with("en-gb") {
        return (
            "English".to_string(),
            "British".to_string(),
            "GB".to_string(),
        );
    }
    if lower.starts_with("pt-br") {
        return (
            "Portuguese".to_string(),
            "Brazilian".to_string(),
            "BR".to_string(),
        );
    }

    match base_code {
        "ru" => ("Russian".to_string(), String::new(), "RU".to_string()),
        "en" => ("English".to_string(), String::new(), "GB".to_string()),
        "uk" => ("Ukrainian".to_string(), String::new(), "UA".to_string()),
        "be" => ("Белорусский".to_string(), String::new(), "BY".to_string()),
        "de" => ("German".to_string(), String::new(), "DE".to_string()),
        "fr" => ("French".to_string(), String::new(), "FR".to_string()),
        "es" => ("Spanish".to_string(), String::new(), "ES".to_string()),
        "it" => ("Italian".to_string(), String::new(), "IT".to_string()),
        "pt" => ("Portuguese".to_string(), String::new(), "PT".to_string()),
        "pl" => ("Polish".to_string(), String::new(), "PL".to_string()),
        "tr" => ("Turkish".to_string(), String::new(), "TR".to_string()),
        "nl" => ("Dutch".to_string(), String::new(), "NL".to_string()),
        "sv" => ("Swedish".to_string(), String::new(), "SE".to_string()),
        "nb" | "no" => ("Norwegian".to_string(), String::new(), "NO".to_string()),
        "da" => ("Danish".to_string(), String::new(), "DK".to_string()),
        "is" => ("Icelandic".to_string(), String::new(), "IS".to_string()),
        "ro" => ("Romanian".to_string(), String::new(), "RO".to_string()),
        "cy" => ("Welsh".to_string(), String::new(), "GB-WLS".to_string()),
        "ar" => ("Arabic".to_string(), String::new(), "ARAB".to_string()),
        "hi" => ("Hindi".to_string(), String::new(), "IN".to_string()),
        "cs" => ("Czech".to_string(), String::new(), "CZ".to_string()),
        "fi" => ("Finnish".to_string(), String::new(), "FI".to_string()),
        "el" => ("Greek".to_string(), String::new(), "GR".to_string()),
        "he" => ("Hebrew".to_string(), String::new(), "IL".to_string()),
        "vi" => ("Vietnamese".to_string(), String::new(), "VN".to_string()),
        "id" => ("Indonesian".to_string(), String::new(), "ID".to_string()),
        "th" => ("Thai".to_string(), String::new(), "TH".to_string()),
        "ja" => ("Japanese".to_string(), String::new(), "JP".to_string()),
        "ko" => ("Korean".to_string(), String::new(), "KR".to_string()),
        "cmn" | "zh" | "yue" => ("Chinese".to_string(), String::new(), "CN".to_string()),
        _ => (
            language_code.to_string(),
            String::new(),
            base_code.to_uppercase(),
        ),
    }
}

pub fn synthesize_with_espeak(voice_id: &str, text: &str) -> Result<Vec<u8>, String> {
    let trimmed_text = text.trim();
    if trimmed_text.is_empty() {
        return Err("Введите текст для озвучки".to_string());
    }

    let runtime = ensure_espeak_runtime()?;
    logger::info(format!(
        "Запуск eSpeak NG: bin={}, voice={voice_id}, text_bytes={}",
        runtime.binary_path.display(),
        trimmed_text.len()
    ));

    let timestamp_nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let sequence = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let process_id = std::process::id();
    let output_wav_path = std::env::temp_dir().join(format!(
        "openspeech_espeak_{process_id}_{timestamp_nanos}_{sequence}.wav"
    ));

    let mut command = build_espeak_command(&runtime);
    command
        .arg("-v")
        .arg(voice_id)
        .arg("-b")
        .arg("1")
        .arg("--stdin")
        .arg("-w")
        .arg(&output_wav_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command
        .spawn()
        .map_err(|error| format!("Не удалось запустить eSpeak NG: {error}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let write_result = stdin.write_all(trimmed_text.as_bytes());
        drop(stdin);
        if let Err(error) = write_result {
            let _ = child.wait();
            let _ = fs::remove_file(&output_wav_path);
            return Err(format!("Не удалось передать текст в eSpeak NG: {error}"));
        }
    }

    let output = child.wait_with_output().map_err(|error| {
        let _ = fs::remove_file(&output_wav_path);
        format!("Ошибка ожидания завершения eSpeak NG: {error}")
    })?;

    if !output.status.success() {
        let _ = fs::remove_file(&output_wav_path);
        let stderr_text = String::from_utf8_lossy(&output.stderr);
        let message = format!("eSpeak NG завершился с ошибкой: {}", stderr_text.trim());
        logger::error(&message);
        return Err(message);
    }

    let wav_bytes = fs::read(&output_wav_path).map_err(|error| {
        let _ = fs::remove_file(&output_wav_path);
        let message = format!("Не удалось прочитать сгенерированный WAV от eSpeak NG: {error}");
        logger::error(&message);
        message
    })?;
    let _ = fs::remove_file(&output_wav_path);

    if wav_bytes.len() < 44 || &wav_bytes[0..4] != b"RIFF" || &wav_bytes[8..12] != b"WAVE" {
        let message = format!(
            "eSpeak NG вернул пустой или повреждённый WAV-файл ({} Б)",
            wav_bytes.len()
        );
        logger::error(&message);
        return Err(message);
    }

    logger::info(format!("eSpeak NG завершил синтез: {} Б", wav_bytes.len()));
    Ok(wav_bytes)
}

fn build_espeak_command(runtime: &EspeakRuntime) -> Command {
    let mut command = Command::new(&runtime.binary_path);

    if let Some(data_parent_dir) = &runtime.data_parent_dir {
        command.arg(format!("--path={}", data_parent_dir.display()));
    }

    if let Some(binary_dir) = runtime.binary_path.parent() {
        command.current_dir(binary_dir);
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    command
}

#[cfg(any(has_embedded_espeak, test))]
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
    fn parse_espeak_voices_handles_header_and_variants() {
        let sample = "\
Pty Language       Age/Gender VoiceName          File                 Other Languages
 5  ru              --/M      Russian            zle/ru
 2  ru-lv           --/M      Russian_(Latvia)   zle/ru-LV
 5  en-us           --/F      English_(America)  gmw/en-US            (en 2)
 5  variant         --/M      Adam               !v/adam
";
        let voices = parse_espeak_voices_output(sample);
        assert_eq!(voices.len(), 3);
        assert_eq!(voices[0].vid, "ru");
        assert_eq!(voices[0].lang, "Russian");
        assert_eq!(voices[0].gender, "M");
        assert_eq!(voices[0].provider, TtsProvider::EspeakNg);

        assert_eq!(voices[1].vid, "ru-lv");
        assert_eq!(voices[1].name, "Russian (Latvia)");

        assert_eq!(voices[2].vid, "en-us");
        assert_eq!(voices[2].lang, "English");
        assert_eq!(voices[2].accent, "American");
        assert_eq!(voices[2].gender, "F");
    }

    #[test]
    fn builtin_espeak_voices_include_russian() {
        let voices = builtin_espeak_voices();
        assert!(voices.iter().any(|voice| voice.vid == "ru"));
        assert!(
            voices
                .iter()
                .all(|voice| voice.provider == TtsProvider::EspeakNg)
        );
    }

    #[test]
    fn safe_relative_path_rejects_traversal() {
        assert!(is_safe_relative_path(Path::new("espeak-ng-data/ru_dict")));
        assert!(!is_safe_relative_path(Path::new("../escape")));
        assert!(!is_safe_relative_path(Path::new("/etc/passwd")));
    }

    #[test]
    fn espeak_synthesizes_russian_wav_if_installed() {
        if !cfg!(has_embedded_espeak) && find_existing_espeak_runtime().is_none() {
            return;
        }
        let wav_bytes =
            synthesize_with_espeak("ru", "Привет, проверка.").expect("synthesis failed");
        assert!(wav_bytes.len() > 100);
        assert_eq!(&wav_bytes[0..4], b"RIFF");
        assert_eq!(&wav_bytes[8..12], b"WAVE");
        let riff_size =
            u32::from_le_bytes([wav_bytes[4], wav_bytes[5], wav_bytes[6], wav_bytes[7]]);
        assert_eq!(riff_size as usize, wav_bytes.len() - 8);
    }
}
