use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

#[cfg(not(target_os = "windows"))]
use flate2::read::GzDecoder;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
#[cfg(not(target_os = "windows"))]
use tar::Archive;

use crate::logger;

const PIPER_VOICES_CATALOG_URL: &str =
    "https://huggingface.co/rhasspy/piper-voices/raw/main/voices.json";
#[cfg(not(target_os = "windows"))]
const PIPER_LINUX_ARCHIVE_URL: &str =
    "https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_linux_x86_64.tar.gz";
#[cfg(target_os = "windows")]
const PIPER_WINDOWS_ARCHIVE_URL: &str =
    "https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_windows_amd64.zip";

#[cfg(target_os = "windows")]
const PIPER_BINARY_NAME: &str = "piper.exe";
#[cfg(not(target_os = "windows"))]
const PIPER_BINARY_NAME: &str = "piper";

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HfModelEntry {
    pub id: String,
    pub repo_id: String,
    pub name: String,
    pub language_code: String,
    pub language_display: String,
    pub quality: String,
    pub onnx_path: String,
    pub config_path: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HfInstalledModel {
    pub id: String,
    pub repo_id: String,
    pub name: String,
    pub language_code: String,
    pub language_display: String,
    pub quality: String,
    pub onnx_local_path: PathBuf,
    pub config_local_path: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct HfRepoSummary {
    pub repo_id: String,
    pub downloads: u64,
    pub likes: u64,
}

#[derive(Debug, Deserialize)]
struct PiperVoicesCatalogEntry {
    key: String,
    name: String,
    quality: String,
    language: PiperCatalogLanguage,
    files: HashMap<String, PiperCatalogFile>,
}

#[derive(Debug, Deserialize)]
struct PiperCatalogLanguage {
    code: String,
    name_english: String,
}

#[derive(Debug, Deserialize)]
struct PiperCatalogFile {
    size_bytes: u64,
}

#[derive(Debug, Deserialize)]
struct HfApiModelInfo {
    id: String,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    likes: u64,
    #[serde(default)]
    siblings: Vec<HfApiSibling>,
}

#[derive(Debug, Deserialize)]
struct HfApiSibling {
    rfilename: String,
    #[serde(default)]
    size: Option<u64>,
}

pub fn openspeech_data_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        for env_name in ["LOCALAPPDATA", "APPDATA"] {
            if let Ok(base_dir) = std::env::var(env_name) {
                let trimmed = base_dir.trim();
                if !trimmed.is_empty() {
                    let data_dir = PathBuf::from(trimmed).join("openspeech");
                    return Some(data_dir);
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
            .join("openspeech");
        return Some(fallback_dir);
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(xdg_data) = std::env::var("XDG_DATA_HOME") {
            let trimmed = xdg_data.trim();
            if !trimmed.is_empty() {
                let data_dir = PathBuf::from(trimmed).join("openspeech");
                return Some(data_dir);
            }
        }

        let home = std::env::var("HOME").ok()?;
        let fallback_dir = PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("openspeech");
        Some(fallback_dir)
    }
}

fn hf_models_root_dir() -> Result<PathBuf, String> {
    let data_dir = openspeech_data_dir().ok_or_else(|| {
        "Не удалось определить домашнюю директорию для хранения моделей".to_string()
    })?;
    Ok(data_dir.join("hf_models"))
}

fn local_piper_binary_path() -> Option<PathBuf> {
    let data_dir = openspeech_data_dir()?;
    let binary_path = data_dir.join("piper").join("piper").join(PIPER_BINARY_NAME);
    Some(binary_path)
}

pub fn find_piper_binary() -> Option<PathBuf> {
    if let Some(local_path) = local_piper_binary_path()
        && local_path.is_file()
    {
        return Some(local_path);
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(path_var) = std::env::var_os("PATH") {
            for directory in std::env::split_paths(&path_var) {
                let candidate = directory.join(PIPER_BINARY_NAME);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(output) = Command::new("which").arg("piper").output()
            && output.status.success()
        {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let trimmed = stdout.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed));
            }
        }
    }

    None
}

fn build_hf_client(timeout_secs: u64) -> Result<Client, String> {
    Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent("openspeech/0.2")
        .build()
        .map_err(|error| format!("Не удалось создать HTTP-клиент: {error}"))
}

pub fn fetch_piper_voices_catalog() -> Result<Vec<HfModelEntry>, String> {
    let client = build_hf_client(30)?;
    let response = client
        .get(PIPER_VOICES_CATALOG_URL)
        .send()
        .map_err(|error| format!("Не удалось загрузить каталог Hugging Face: {error}"))?;

    if !response.status().is_success() {
        let status = response.status();
        return Err(format!("Hugging Face вернул код {status}"));
    }

    let raw_catalog: HashMap<String, PiperVoicesCatalogEntry> = response
        .json()
        .map_err(|error| format!("Ошибка разбора каталога piper-voices: {error}"))?;

    let mut entries = Vec::new();
    for (_key, item) in raw_catalog {
        let mut onnx_path: Option<String> = None;
        let mut config_path: Option<String> = None;
        let mut total_size: u64 = 0;

        for (file_path, file_info) in &item.files {
            if file_path.ends_with(".onnx") {
                onnx_path = Some(file_path.clone());
                total_size += file_info.size_bytes;
            } else if file_path.ends_with(".onnx.json") {
                config_path = Some(file_path.clone());
                total_size += file_info.size_bytes;
            }
        }

        let (Some(onnx), Some(config)) = (onnx_path, config_path) else {
            continue;
        };

        let language_display =
            map_piper_language_to_ru(&item.language.name_english, &item.language.code);
        let display_name = format!("{} ({})", capitalize_first(&item.name), item.quality);

        entries.push(HfModelEntry {
            id: item.key,
            repo_id: "rhasspy/piper-voices".to_string(),
            name: display_name,
            language_code: item.language.code,
            language_display,
            quality: item.quality,
            onnx_path: onnx,
            config_path: config,
            size_bytes: total_size,
        });
    }

    entries.sort_by(|left, right| {
        let left_ru = left.language_code.starts_with("ru");
        let right_ru = right.language_code.starts_with("ru");
        right_ru
            .cmp(&left_ru)
            .then_with(|| left.language_display.cmp(&right.language_display))
            .then_with(|| left.name.cmp(&right.name))
    });

    Ok(entries)
}

pub fn search_hf_tts_repos(query: &str) -> Result<Vec<HfRepoSummary>, String> {
    let client = build_hf_client(20)?;
    let trimmed = query.trim();
    let search_term = if trimmed.is_empty() { "piper" } else { trimmed };

    let response = client
        .get("https://huggingface.co/api/models")
        .query(&[
            ("search", search_term),
            ("filter", "onnx"),
            ("sort", "downloads"),
            ("direction", "-1"),
            ("limit", "25"),
        ])
        .send()
        .map_err(|error| format!("Ошибка поиска на Hugging Face: {error}"))?;

    if !response.status().is_success() {
        let status = response.status();
        return Err(format!("Поиск Hugging Face вернул код {status}"));
    }

    let models: Vec<HfApiModelInfo> = response
        .json()
        .map_err(|error| format!("Не удалось разобрать результаты поиска HF: {error}"))?;

    let summaries = models
        .into_iter()
        .map(|model| HfRepoSummary {
            repo_id: model.id,
            downloads: model.downloads,
            likes: model.likes,
        })
        .collect();

    Ok(summaries)
}

pub fn inspect_hf_repo_models(repo_id: &str) -> Result<Vec<HfModelEntry>, String> {
    let clean_repo = repo_id
        .trim()
        .trim_start_matches("https://huggingface.co/")
        .trim_end_matches('/');

    if clean_repo.is_empty() || !clean_repo.contains('/') {
        return Err(
            "Укажите репозиторий в формате автор/название (например: rhasspy/piper-voices)"
                .to_string(),
        );
    }

    let client = build_hf_client(25)?;
    let api_url = format!("https://huggingface.co/api/models/{clean_repo}");
    let response = client
        .get(&api_url)
        .query(&[("blobs", "true")])
        .send()
        .map_err(|error| format!("Не удалось получить данные репозитория {clean_repo}: {error}"))?;

    if !response.status().is_success() {
        let status = response.status();
        return Err(format!(
            "Репозиторий {clean_repo} недоступен (код {status})"
        ));
    }

    let model_info: HfApiModelInfo = response
        .json()
        .map_err(|error| format!("Ошибка разбора файлов репозитория {clean_repo}: {error}"))?;

    let file_set: HashSet<&str> = model_info
        .siblings
        .iter()
        .map(|sibling| sibling.rfilename.as_str())
        .collect();

    let mut entries = Vec::new();
    for sibling in &model_info.siblings {
        if !sibling.rfilename.ends_with(".onnx") {
            continue;
        }

        let expected_config = format!("{}.json", sibling.rfilename);
        if !file_set.contains(expected_config.as_str()) {
            continue;
        }

        let file_stem = Path::new(&sibling.rfilename)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("model")
            .to_string();

        let sanitized_repo = clean_repo.replace('/', "__");
        let model_id = format!("{sanitized_repo}__{file_stem}");

        let (lang_code, lang_display) = infer_language_from_filename(&file_stem);
        let config_size = model_info
            .siblings
            .iter()
            .find(|item| item.rfilename == expected_config)
            .and_then(|item| item.size)
            .unwrap_or(0);
        let total_size = sibling.size.unwrap_or(0) + config_size;

        entries.push(HfModelEntry {
            id: model_id,
            repo_id: clean_repo.to_string(),
            name: file_stem,
            language_code: lang_code,
            language_display: lang_display,
            quality: "custom".to_string(),
            onnx_path: sibling.rfilename.clone(),
            config_path: expected_config,
            size_bytes: total_size,
        });
    }

    if entries.is_empty() {
        return Err(format!(
            "В репозитории {clean_repo} не найдено совместимых Piper-моделей (.onnx + .onnx.json)"
        ));
    }

    Ok(entries)
}

pub fn ensure_piper_installed<F>(mut on_status: F) -> Result<PathBuf, String>
where
    F: FnMut(String),
{
    if let Some(existing_path) = find_piper_binary() {
        return Ok(existing_path);
    }

    let data_dir = openspeech_data_dir()
        .ok_or_else(|| "Не удалось определить папку данных пользователя".to_string())?;
    let piper_root = data_dir.join("piper");
    fs::create_dir_all(&piper_root)
        .map_err(|error| format!("Не удалось создать папку для Piper: {error}"))?;

    #[cfg(target_os = "windows")]
    let archive_url = PIPER_WINDOWS_ARCHIVE_URL;
    #[cfg(not(target_os = "windows"))]
    let archive_url = PIPER_LINUX_ARCHIVE_URL;

    #[cfg(target_os = "windows")]
    let archive_filename = "piper_windows_amd64.zip";
    #[cfg(not(target_os = "windows"))]
    let archive_filename = "piper_linux_x86_64.tar.gz";

    #[cfg(target_os = "windows")]
    let status_message = "Скачивание локального движка Piper TTS (~22 МБ)...";
    #[cfg(not(target_os = "windows"))]
    let status_message = "Скачивание локального движка Piper TTS (~26 МБ)...";

    on_status(status_message.to_string());

    let client = build_hf_client(180)?;
    let mut response = client
        .get(archive_url)
        .send()
        .map_err(|error| format!("Не удалось скачать движок Piper: {error}"))?;

    if !response.status().is_success() {
        let status = response.status();
        return Err(format!("Ошибка скачивания движка Piper (код {status})"));
    }

    let archive_path = piper_root.join(archive_filename);
    {
        let mut out_file = fs::File::create(&archive_path)
            .map_err(|error| format!("Не удалось создать файл архива Piper: {error}"))?;
        let mut buffer = [0u8; 65536];
        loop {
            let read_bytes = response
                .read(&mut buffer)
                .map_err(|error| format!("Ошибка загрузки архива Piper: {error}"))?;
            if read_bytes == 0 {
                break;
            }
            out_file
                .write_all(&buffer[..read_bytes])
                .map_err(|error| format!("Ошибка записи архива Piper: {error}"))?;
        }
    }

    on_status("Распаковка движка Piper TTS...".to_string());

    #[cfg(target_os = "windows")]
    {
        let archive_file = fs::File::open(&archive_path)
            .map_err(|error| format!("Не удалось открыть скачанный архив Piper: {error}"))?;
        let mut zip_archive = zip::ZipArchive::new(archive_file)
            .map_err(|error| format!("Не удалось прочитать ZIP-архив Piper: {error}"))?;
        zip_archive
            .extract(&piper_root)
            .map_err(|error| format!("Не удалось распаковать ZIP-архив Piper: {error}"))?;
    }

    #[cfg(not(target_os = "windows"))]
    {
        let archive_file = fs::File::open(&archive_path)
            .map_err(|error| format!("Не удалось открыть скачанный архив Piper: {error}"))?;
        let gz_decoder = GzDecoder::new(archive_file);
        let mut tar_archive = Archive::new(gz_decoder);
        tar_archive
            .unpack(&piper_root)
            .map_err(|error| format!("Не удалось распаковать архив Piper: {error}"))?;
    }

    let _ = fs::remove_file(&archive_path);

    let binary_path = piper_root.join("piper").join(PIPER_BINARY_NAME);
    if !binary_path.is_file() {
        return Err(format!(
            "После распаковки бинарник {PIPER_BINARY_NAME} не найден"
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = fs::metadata(&binary_path) {
            let mut perms = metadata.permissions();
            perms.set_mode(0o755);
            let _ = fs::set_permissions(&binary_path, perms);
        }
    }

    Ok(binary_path)
}

pub fn download_hf_model<F>(
    entry: &HfModelEntry,
    mut on_status: F,
) -> Result<HfInstalledModel, String>
where
    F: FnMut(String),
{
    let _piper_bin = ensure_piper_installed(&mut on_status)?;

    let models_root = hf_models_root_dir()?;
    let safe_dir_name = sanitize_id_for_path(&entry.id);
    let model_dir = models_root.join(&safe_dir_name);
    fs::create_dir_all(&model_dir)
        .map_err(|error| format!("Не удалось создать папку модели: {error}"))?;

    let onnx_filename = Path::new(&entry.onnx_path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("model.onnx");
    let config_filename = Path::new(&entry.config_path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("model.onnx.json");

    let onnx_local_path = model_dir.join(onnx_filename);
    let config_local_path = model_dir.join(config_filename);

    let client = build_hf_client(300)?;

    on_status(format!("Скачивание конфига {}...", entry.name));
    let config_url = format!(
        "https://huggingface.co/{}/resolve/main/{}",
        entry.repo_id, entry.config_path
    );
    download_file_to_disk(&client, &config_url, &config_local_path)?;

    on_status(format!("Скачивание модели {}...", entry.name));
    let onnx_url = format!(
        "https://huggingface.co/{}/resolve/main/{}",
        entry.repo_id, entry.onnx_path
    );
    download_file_to_disk(&client, &onnx_url, &onnx_local_path)?;

    let installed = HfInstalledModel {
        id: entry.id.clone(),
        repo_id: entry.repo_id.clone(),
        name: entry.name.clone(),
        language_code: entry.language_code.clone(),
        language_display: entry.language_display.clone(),
        quality: entry.quality.clone(),
        onnx_local_path,
        config_local_path,
    };

    let meta_path = model_dir.join("meta.json");
    let meta_json = serde_json::to_string_pretty(&installed)
        .map_err(|error| format!("Ошибка сериализации метаданных модели: {error}"))?;
    fs::write(&meta_path, meta_json)
        .map_err(|error| format!("Не удалось сохранить meta.json: {error}"))?;

    Ok(installed)
}

fn download_file_to_disk(client: &Client, url: &str, dest_path: &Path) -> Result<(), String> {
    let mut response = client
        .get(url)
        .send()
        .map_err(|error| format!("Ошибка скачивания {url}: {error}"))?;

    if !response.status().is_success() {
        let status = response.status();
        return Err(format!(
            "Hugging Face вернул код {status} при скачивании файла"
        ));
    }

    let temp_path = dest_path.with_extension("part");
    let mut file = fs::File::create(&temp_path)
        .map_err(|error| format!("Не удалось создать файл {}: {error}", temp_path.display()))?;

    let mut buffer = [0u8; 65536];
    loop {
        let read_bytes = response
            .read(&mut buffer)
            .map_err(|error| format!("Ошибка чтения потока загрузки: {error}"))?;
        if read_bytes == 0 {
            break;
        }
        file.write_all(&buffer[..read_bytes])
            .map_err(|error| format!("Ошибка записи на диск: {error}"))?;
    }

    fs::rename(&temp_path, dest_path)
        .map_err(|error| format!("Не удалось сохранить скачанный файл: {error}"))?;

    Ok(())
}

pub fn list_installed_models() -> Vec<HfInstalledModel> {
    let Ok(models_root) = hf_models_root_dir() else {
        return Vec::new();
    };

    let Ok(entries) = fs::read_dir(&models_root) else {
        return Vec::new();
    };

    let mut installed = Vec::new();
    for dir_entry in entries.flatten() {
        let meta_path = dir_entry.path().join("meta.json");
        if !meta_path.is_file() {
            continue;
        }
        let Ok(content) = fs::read_to_string(&meta_path) else {
            continue;
        };
        let Ok(model) = serde_json::from_str::<HfInstalledModel>(&content) else {
            continue;
        };
        if model.onnx_local_path.is_file() && model.config_local_path.is_file() {
            installed.push(model);
        }
    }

    installed.sort_by(|left, right| left.name.cmp(&right.name));
    installed
}

pub fn delete_installed_model(model_id: &str) -> Result<(), String> {
    let models_root = hf_models_root_dir()?;
    let safe_dir_name = sanitize_id_for_path(model_id);
    let model_dir = models_root.join(safe_dir_name);
    if model_dir.exists() {
        fs::remove_dir_all(&model_dir)
            .map_err(|error| format!("Не удалось удалить модель: {error}"))?;
    }
    Ok(())
}

pub fn synthesize_with_piper(model: &HfInstalledModel, text: &str) -> Result<Vec<u8>, String> {
    let piper_bin = find_piper_binary().ok_or_else(|| {
        "Движок Piper не установлен. Перекачайте модель из окна Hugging Face.".to_string()
    })?;
    logger::info(format!(
        "Запуск Piper TTS: bin={}, model={}, text_bytes={}",
        piper_bin.display(),
        model.id,
        text.len()
    ));

    let unique_suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let output_wav_path =
        std::env::temp_dir().join(format!("openspeech_piper_{unique_suffix}.wav"));

    let mut command = Command::new(&piper_bin);
    command
        .arg("--model")
        .arg(&model.onnx_local_path)
        .arg("--config")
        .arg(&model.config_local_path)
        .arg("--output_file")
        .arg(&output_wav_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(piper_dir) = piper_bin.parent() {
        command.current_dir(piper_dir);
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = command
        .spawn()
        .map_err(|error| format!("Не удалось запустить Piper TTS: {error}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|error| format!("Не удалось передать текст в Piper: {error}"))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|error| format!("Ошибка ожидания завершения Piper: {error}"))?;

    if !output.status.success() {
        let _ = fs::remove_file(&output_wav_path);
        let stderr_text = String::from_utf8_lossy(&output.stderr);
        let message = format!("Piper завершился с ошибкой: {}", stderr_text.trim());
        logger::error(&message);
        return Err(message);
    }

    let wav_bytes = fs::read(&output_wav_path).map_err(|error| {
        let message = format!("Не удалось прочитать сгенерированный WAV: {error}");
        logger::error(&message);
        message
    })?;
    let _ = fs::remove_file(&output_wav_path);

    if wav_bytes.is_empty() {
        let message = "Piper вернул пустой аудиофайл".to_string();
        logger::error(&message);
        return Err(message);
    }

    logger::info(format!("Piper завершил синтез: {} Б", wav_bytes.len()));
    Ok(wav_bytes)
}

fn sanitize_id_for_path(raw: &str) -> String {
    raw.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn capitalize_first(input: &str) -> String {
    let mut chars = input.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => {
            let upper: String = first.to_uppercase().collect();
            format!("{upper}{}", chars.as_str())
        }
    }
}

fn map_piper_language_to_ru(english_name: &str, code: &str) -> String {
    let lower_code = code.to_lowercase();
    if lower_code.starts_with("ru") {
        return "Русский".to_string();
    }
    if lower_code.starts_with("en") {
        return "Английский".to_string();
    }
    if lower_code.starts_with("uk") {
        return "Украинский".to_string();
    }
    if lower_code.starts_with("de") {
        return "Немецкий".to_string();
    }
    if lower_code.starts_with("fr") {
        return "Французский".to_string();
    }
    if lower_code.starts_with("es") {
        return "Испанский".to_string();
    }
    if lower_code.starts_with("it") {
        return "Итальянский".to_string();
    }
    if lower_code.starts_with("pl") {
        return "Польский".to_string();
    }
    if lower_code.starts_with("zh") {
        return "Китайский".to_string();
    }
    if lower_code.starts_with("ja") {
        return "Японский".to_string();
    }
    if lower_code.starts_with("ko") {
        return "Корейский".to_string();
    }
    if lower_code.starts_with("tr") {
        return "Турецкий".to_string();
    }
    if lower_code.starts_with("pt") {
        return "Португальский".to_string();
    }
    english_name.to_string()
}

fn infer_language_from_filename(stem: &str) -> (String, String) {
    let lower = stem.to_lowercase();
    if lower.starts_with("ru_") || lower.starts_with("ru-") {
        return ("ru_RU".to_string(), "Русский".to_string());
    }
    if lower.starts_with("en_") || lower.starts_with("en-") {
        return ("en_US".to_string(), "Английский".to_string());
    }
    if lower.starts_with("uk_") || lower.starts_with("uk-") {
        return ("uk_UA".to_string(), "Украинский".to_string());
    }
    ("custom".to_string(), "Другой".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_id_replaces_unsafe_chars() {
        assert_eq!(sanitize_id_for_path("author/model:v1"), "author_model_v1");
        assert_eq!(
            sanitize_id_for_path("ru_RU-dmitri-medium"),
            "ru_RU-dmitri-medium"
        );
    }

    #[test]
    fn language_mapping_works() {
        assert_eq!(map_piper_language_to_ru("Russian", "ru_RU"), "Русский");
        assert_eq!(map_piper_language_to_ru("English", "en_US"), "Английский");
    }
}
