use std::collections::HashMap;
use std::time::Duration;

use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};

use crate::espeak::{load_espeak_voices, synthesize_with_espeak};
use crate::huggingface::{list_installed_models, synthesize_with_piper};
use crate::logger;

const VOICES_CATALOG_URL: &str = "https://lazypy.ro/tts/assets/js/voices.json";
const TTS_REQUEST_URL: &str = "https://lazypy.ro/tts/request_tts.php";
const DEFAULT_VOICES_JSON: &str = include_str!("default_voices.json");

/// Безопасный лимит размера одной части в байтах UTF-8 для онлайн-API.
pub const MAX_CHUNK_BYTES: usize = 480;

/// Размер одного фрагмента при докачке аудио через HTTP Range (меньше порога ~16 КБ,
/// на котором часть фильтров и провайдеров обрывает соединения к Cloudflare).
const AUDIO_RANGE_CHUNK_BYTES: usize = 12 * 1024;
const AUDIO_RANGE_MAX_RETRIES: usize = 3;
const MAX_DOWNLOAD_AUDIO_BYTES: usize = 50 * 1024 * 1024;

/// `(bytes, optional Content-Range (start, end, total), is_full_body)`
type RangeDownloadChunk = (Vec<u8>, Option<(usize, usize, usize)>, bool);

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub enum TtsProvider {
    #[default]
    Streamlabs,
    BingTranslator,
    Cerence,
    Oddcast,
    GoogleTranslate,
    GoogleDirect,
    ISpeech,
    TikTok,
    VoiceForge,
    Cepstral,
    HuggingFace,
    EspeakNg,
}

impl TtsProvider {
    pub const ALL: [TtsProvider; 12] = [
        TtsProvider::Streamlabs,
        TtsProvider::BingTranslator,
        TtsProvider::Cerence,
        TtsProvider::Oddcast,
        TtsProvider::GoogleTranslate,
        TtsProvider::GoogleDirect,
        TtsProvider::ISpeech,
        TtsProvider::TikTok,
        TtsProvider::VoiceForge,
        TtsProvider::Cepstral,
        TtsProvider::HuggingFace,
        TtsProvider::EspeakNg,
    ];

    pub fn id(self) -> &'static str {
        match self {
            TtsProvider::Streamlabs => "streamlabs",
            TtsProvider::BingTranslator => "bing",
            TtsProvider::Cerence => "cerence",
            TtsProvider::Oddcast => "oddcast",
            TtsProvider::GoogleTranslate => "gtranslate",
            TtsProvider::GoogleDirect => "google_direct",
            TtsProvider::ISpeech => "ispeech",
            TtsProvider::TikTok => "tiktok",
            TtsProvider::VoiceForge => "voiceforge",
            TtsProvider::Cepstral => "cepstral",
            TtsProvider::HuggingFace => "huggingface",
            TtsProvider::EspeakNg => "espeak_ng",
        }
    }

    pub fn from_id(raw_id: &str) -> Option<Self> {
        let normalized = raw_id.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "streamlabs" | "polly" => Some(TtsProvider::Streamlabs),
            "bing" | "bing_translator" => Some(TtsProvider::BingTranslator),
            "cerence" => Some(TtsProvider::Cerence),
            "oddcast" => Some(TtsProvider::Oddcast),
            "gtranslate" | "google_translate" => Some(TtsProvider::GoogleTranslate),
            "google_direct" | "google" => Some(TtsProvider::GoogleDirect),
            "ispeech" => Some(TtsProvider::ISpeech),
            "tiktok" => Some(TtsProvider::TikTok),
            "voiceforge" => Some(TtsProvider::VoiceForge),
            "cepstral" => Some(TtsProvider::Cepstral),
            "huggingface" | "hf" | "piper" => Some(TtsProvider::HuggingFace),
            "espeak_ng" | "espeak" | "espeak-ng" => Some(TtsProvider::EspeakNg),
            _ => None,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            TtsProvider::Streamlabs => "Streamlabs (Polly)",
            TtsProvider::BingTranslator => "Bing Neural",
            TtsProvider::Cerence => "Cerence",
            TtsProvider::Oddcast => "Oddcast",
            TtsProvider::GoogleTranslate => "Google Translate",
            TtsProvider::GoogleDirect => "Google (прямой)",
            TtsProvider::ISpeech => "iSpeech",
            TtsProvider::TikTok => "TikTok",
            TtsProvider::VoiceForge => "VoiceForge",
            TtsProvider::Cepstral => "Cepstral",
            TtsProvider::HuggingFace => "Hugging Face (локально)",
            TtsProvider::EspeakNg => "eSpeak NG (локально)",
        }
    }

    pub fn short_badge(self) -> &'static str {
        match self {
            TtsProvider::Streamlabs => "Polly",
            TtsProvider::BingTranslator => "Bing",
            TtsProvider::Cerence => "Cerence",
            TtsProvider::Oddcast => "Oddcast",
            TtsProvider::GoogleTranslate => "GTranslate",
            TtsProvider::GoogleDirect => "Google",
            TtsProvider::ISpeech => "iSpeech",
            TtsProvider::TikTok => "TikTok",
            TtsProvider::VoiceForge => "VoiceForge",
            TtsProvider::Cepstral => "Cepstral",
            TtsProvider::HuggingFace => "HF Piper",
            TtsProvider::EspeakNg => "eSpeak NG",
        }
    }

    pub fn lazypy_service_name(self) -> Option<&'static str> {
        match self {
            TtsProvider::Streamlabs => Some("Streamlabs"),
            TtsProvider::BingTranslator => Some("Bing Translator"),
            TtsProvider::Cerence => Some("Cerence"),
            TtsProvider::Oddcast => Some("Oddcast"),
            TtsProvider::GoogleTranslate => Some("Google Translate"),
            TtsProvider::ISpeech => Some("iSpeech"),
            TtsProvider::TikTok => Some("TikTok"),
            TtsProvider::VoiceForge => Some("VoiceForge"),
            TtsProvider::Cepstral => Some("Cepstral"),
            TtsProvider::GoogleDirect | TtsProvider::HuggingFace | TtsProvider::EspeakNg => None,
        }
    }

    pub fn from_lazypy_service(name: &str) -> Option<Self> {
        match name {
            "Streamlabs" => Some(TtsProvider::Streamlabs),
            "Bing Translator" => Some(TtsProvider::BingTranslator),
            "Cerence" => Some(TtsProvider::Cerence),
            "Oddcast" => Some(TtsProvider::Oddcast),
            "Google Translate" => Some(TtsProvider::GoogleTranslate),
            "iSpeech" => Some(TtsProvider::ISpeech),
            "TikTok" => Some(TtsProvider::TikTok),
            "VoiceForge" => Some(TtsProvider::VoiceForge),
            "Cepstral" => Some(TtsProvider::Cepstral),
            _ => None,
        }
    }

    pub fn max_chunk_bytes(self) -> Option<usize> {
        match self {
            TtsProvider::HuggingFace | TtsProvider::EspeakNg => None,
            TtsProvider::GoogleDirect | TtsProvider::GoogleTranslate => Some(280),
            _ => Some(MAX_CHUNK_BYTES),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VoiceInfo {
    pub vid: String,
    pub name: String,
    #[serde(default)]
    pub flag: String,
    pub lang: String,
    #[serde(default)]
    pub accent: String,
    #[serde(default)]
    pub gender: String,
    #[serde(default)]
    pub provider: TtsProvider,
}

impl VoiceInfo {
    pub fn unique_key(&self) -> String {
        format!("{}:{}", self.provider.id(), self.vid)
    }

    pub fn display_title(&self) -> String {
        if self.provider == TtsProvider::Streamlabs && self.vid == "Maxim" {
            return "Maxim (Бот Максим)".to_string();
        }
        self.name.clone()
    }

    pub fn gender_label(&self) -> &str {
        match self.gender.as_str() {
            "M" => "Муж.",
            "F" => "Жен.",
            _ => "",
        }
    }

    pub fn language_display(&self) -> String {
        let base_language = match self.lang.as_str() {
            "Russian" | "Русский" => "Русский",
            "English" | "Английский" => "Английский",
            "Ukrainian" | "Украинский" => "Украинский",
            "German" | "Немецкий" => "Немецкий",
            "French" | "Французский" => "Французский",
            "Spanish" | "Испанский" => "Испанский",
            "Italian" | "Итальянский" => "Итальянский",
            "Portuguese" | "Португальский" => "Португальский",
            "Japanese" | "Японский" => "Японский",
            "Korean" | "Корейский" => "Корейский",
            "Chinese" | "Китайский" => "Китайский",
            "Polish" | "Польский" => "Польский",
            "Turkish" | "Турецкий" => "Турецкий",
            "Dutch" => "Нидерландский",
            "Swedish" => "Шведский",
            "Norwegian" => "Норвежский",
            "Danish" => "Датский",
            "Icelandic" => "Исландский",
            "Romanian" => "Румынский",
            "Welsh" => "Валлийский",
            "Arabic" => "Арабский",
            "Hindi" => "Хинди",
            "Czech" => "Чешский",
            "Finnish" => "Финский",
            "Greek" => "Греческий",
            "Hebrew" => "Иврит",
            "Vietnamese" => "Вьетнамский",
            "Indonesian" => "Индонезийский",
            "Thai" => "Тайский",
            other => other,
        };

        if self.accent.is_empty() {
            return base_language.to_string();
        }

        let accent_text = match self.accent.as_str() {
            "British" => "Брит.",
            "American" => "США",
            "Australian" => "Австрал.",
            "Indian" => "Индия",
            "Welsh" => "Уэльс",
            "Canadian" => "Канада",
            "European" => "Европа",
            "Mexican" => "Мексика",
            "Brazilian" => "Бразилия",
            "US" => "США",
            "England" => "Англия",
            "Mandarin" => "Мандарин",
            other => other,
        };

        format!("{base_language} ({accent_text})")
    }

    pub fn subtitle(&self) -> String {
        let language = self.language_display();
        let gender = self.gender_label();
        let badge = self.provider.short_badge();

        if gender.is_empty() {
            format!("{language} · {badge}")
        } else {
            format!("{language} · {gender} · {badge}")
        }
    }

    pub fn is_russian(&self) -> bool {
        self.lang.eq_ignore_ascii_case("Russian") || self.lang == "Русский"
    }
}

#[derive(Debug, Deserialize)]
struct ServiceCatalog {
    voices: Vec<VoiceInfo>,
}

#[derive(Debug, Deserialize)]
struct TtsApiResponse {
    success: bool,
    audio_url: Option<String>,
    error_msg: Option<String>,
}

pub fn load_default_voices() -> Vec<VoiceInfo> {
    let parsed: Result<Vec<VoiceInfo>, _> = serde_json::from_str(DEFAULT_VOICES_JSON);
    let mut voices = match parsed {
        Ok(list) => list,
        Err(_) => vec![VoiceInfo {
            vid: "Maxim".to_string(),
            name: "Maxim".to_string(),
            flag: "RU".to_string(),
            lang: "Russian".to_string(),
            accent: String::new(),
            gender: "M".to_string(),
            provider: TtsProvider::Streamlabs,
        }],
    };

    voices.extend(builtin_extra_provider_voices());
    voices.extend(load_huggingface_voices());
    voices.extend(load_espeak_voices());

    sort_voices_with_maxim_first(&mut voices);
    voices
}

pub fn load_huggingface_voices() -> Vec<VoiceInfo> {
    list_installed_models()
        .into_iter()
        .map(|model| VoiceInfo {
            vid: model.id,
            name: model.name,
            flag: model.language_code,
            lang: model.language_display,
            accent: String::new(),
            gender: String::new(),
            provider: TtsProvider::HuggingFace,
        })
        .collect()
}

fn builtin_extra_provider_voices() -> Vec<VoiceInfo> {
    vec![
        // Bing Translator Neural (русские + популярные)
        VoiceInfo {
            vid: "ru-RU-DmitryNeural".to_string(),
            name: "Dmitry Neural".to_string(),
            flag: "RU".to_string(),
            lang: "Russian".to_string(),
            accent: String::new(),
            gender: "M".to_string(),
            provider: TtsProvider::BingTranslator,
        },
        VoiceInfo {
            vid: "ru-RU-SvetlanaNeural".to_string(),
            name: "Svetlana Neural".to_string(),
            flag: "RU".to_string(),
            lang: "Russian".to_string(),
            accent: String::new(),
            gender: "F".to_string(),
            provider: TtsProvider::BingTranslator,
        },
        VoiceInfo {
            vid: "ru-RU-DariyaNeural".to_string(),
            name: "Dariya Neural".to_string(),
            flag: "RU".to_string(),
            lang: "Russian".to_string(),
            accent: String::new(),
            gender: "F".to_string(),
            provider: TtsProvider::BingTranslator,
        },
        VoiceInfo {
            vid: "en-US-GuyNeural".to_string(),
            name: "Guy Neural".to_string(),
            flag: "US".to_string(),
            lang: "English".to_string(),
            accent: "American".to_string(),
            gender: "M".to_string(),
            provider: TtsProvider::BingTranslator,
        },
        VoiceInfo {
            vid: "en-US-JennyNeural".to_string(),
            name: "Jenny Neural".to_string(),
            flag: "US".to_string(),
            lang: "English".to_string(),
            accent: "American".to_string(),
            gender: "F".to_string(),
            provider: TtsProvider::BingTranslator,
        },
        // Cerence (русские)
        VoiceInfo {
            vid: "Yuri".to_string(),
            name: "Yuri".to_string(),
            flag: "RU".to_string(),
            lang: "Russian".to_string(),
            accent: String::new(),
            gender: "M".to_string(),
            provider: TtsProvider::Cerence,
        },
        VoiceInfo {
            vid: "Milena".to_string(),
            name: "Milena".to_string(),
            flag: "RU".to_string(),
            lang: "Russian".to_string(),
            accent: String::new(),
            gender: "F".to_string(),
            provider: TtsProvider::Cerence,
        },
        VoiceInfo {
            vid: "Katya-ml".to_string(),
            name: "Katya".to_string(),
            flag: "RU".to_string(),
            lang: "Russian".to_string(),
            accent: String::new(),
            gender: "F".to_string(),
            provider: TtsProvider::Cerence,
        },
        // iSpeech (русские)
        VoiceInfo {
            vid: "rurussianmale".to_string(),
            name: "Russian Male".to_string(),
            flag: "RU".to_string(),
            lang: "Russian".to_string(),
            accent: String::new(),
            gender: "M".to_string(),
            provider: TtsProvider::ISpeech,
        },
        VoiceInfo {
            vid: "rurussianfemale".to_string(),
            name: "Russian Female".to_string(),
            flag: "RU".to_string(),
            lang: "Russian".to_string(),
            accent: String::new(),
            gender: "F".to_string(),
            provider: TtsProvider::ISpeech,
        },
        // Google Direct (работает напрямую без lazypy.ro)
        VoiceInfo {
            vid: "ru".to_string(),
            name: "Google Русский".to_string(),
            flag: "RU".to_string(),
            lang: "Russian".to_string(),
            accent: String::new(),
            gender: String::new(),
            provider: TtsProvider::GoogleDirect,
        },
        VoiceInfo {
            vid: "en".to_string(),
            name: "Google English".to_string(),
            flag: "US".to_string(),
            lang: "English".to_string(),
            accent: String::new(),
            gender: String::new(),
            provider: TtsProvider::GoogleDirect,
        },
        VoiceInfo {
            vid: "uk".to_string(),
            name: "Google Українська".to_string(),
            flag: "UA".to_string(),
            lang: "Ukrainian".to_string(),
            accent: String::new(),
            gender: String::new(),
            provider: TtsProvider::GoogleDirect,
        },
        VoiceInfo {
            vid: "de".to_string(),
            name: "Google Deutsch".to_string(),
            flag: "DE".to_string(),
            lang: "German".to_string(),
            accent: String::new(),
            gender: String::new(),
            provider: TtsProvider::GoogleDirect,
        },
        VoiceInfo {
            vid: "fr".to_string(),
            name: "Google Français".to_string(),
            flag: "FR".to_string(),
            lang: "French".to_string(),
            accent: String::new(),
            gender: String::new(),
            provider: TtsProvider::GoogleDirect,
        },
        VoiceInfo {
            vid: "es".to_string(),
            name: "Google Español".to_string(),
            flag: "ES".to_string(),
            lang: "Spanish".to_string(),
            accent: String::new(),
            gender: String::new(),
            provider: TtsProvider::GoogleDirect,
        },
        VoiceInfo {
            vid: "ja".to_string(),
            name: "Google 日本語".to_string(),
            flag: "JP".to_string(),
            lang: "Japanese".to_string(),
            accent: String::new(),
            gender: String::new(),
            provider: TtsProvider::GoogleDirect,
        },
    ]
}

pub fn fetch_online_voices() -> Result<Vec<VoiceInfo>, String> {
    let client = build_http_client()?;
    let response = client
        .get(VOICES_CATALOG_URL)
        .send()
        .map_err(|error| format!("Не удалось загрузить список голосов: {error}"))?;

    if !response.status().is_success() {
        let status = response.status();
        return Err(format!("Сервер вернул код {status} при загрузке голосов"));
    }

    let catalog: HashMap<String, ServiceCatalog> = response
        .json()
        .map_err(|error| format!("Не удалось разобрать JSON со списком голосов: {error}"))?;

    let mut voices = Vec::new();
    for (service_name, service_catalog) in catalog {
        let Some(provider) = TtsProvider::from_lazypy_service(&service_name) else {
            continue;
        };

        for mut voice in service_catalog.voices {
            voice.provider = provider;
            voices.push(voice);
        }
    }

    if voices.is_empty() {
        return Err("Список голосов пуст".to_string());
    }

    // Добавляем прямой Google Translate TTS и локальные движки (Hugging Face и eSpeak NG)
    for extra_voice in builtin_extra_provider_voices() {
        if extra_voice.provider == TtsProvider::GoogleDirect {
            voices.push(extra_voice);
        }
    }
    voices.extend(load_huggingface_voices());
    voices.extend(load_espeak_voices());

    sort_voices_with_maxim_first(&mut voices);
    Ok(voices)
}

pub fn sort_voices_with_maxim_first(voices: &mut [VoiceInfo]) {
    voices.sort_by(|left, right| {
        let left_priority = voice_sort_priority(left);
        let right_priority = voice_sort_priority(right);

        left_priority
            .cmp(&right_priority)
            .then_with(|| left.lang.cmp(&right.lang))
            .then_with(|| left.name.cmp(&right.name))
    });
}

fn voice_sort_priority(voice: &VoiceInfo) -> u8 {
    if voice.provider == TtsProvider::Streamlabs && voice.vid == "Maxim" {
        return 0;
    }
    if voice.provider == TtsProvider::Streamlabs && voice.vid == "Tatyana" {
        return 1;
    }
    if voice.provider == TtsProvider::HuggingFace && voice.is_russian() {
        return 2;
    }
    if voice.is_russian() {
        return 3;
    }
    if voice.provider == TtsProvider::HuggingFace {
        return 4;
    }
    if voice.vid == "Brian" {
        return 5;
    }
    6
}

fn build_http_client() -> Result<Client, String> {
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
        .user_agent("openspeech/0.2")
        .build()
        .map_err(|error| format!("Не удалось создать HTTP-клиент: {error}"))?;
    Ok(client)
}

fn build_audio_http_client() -> Result<Client, String> {
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(12))
        .pool_max_idle_per_host(0)
        .user_agent("openspeech/0.2")
        .build()
        .map_err(|error| format!("Не удалось создать HTTP-клиент для аудио: {error}"))?;
    Ok(client)
}

fn format_error_chain(error: &dyn std::error::Error) -> String {
    let mut parts = vec![error.to_string()];
    let mut current_source = error.source();
    while let Some(source_error) = current_source {
        let source_text = source_error.to_string();
        if !parts.last().is_some_and(|last| last == &source_text) {
            parts.push(source_text);
        }
        current_source = source_error.source();
    }
    parts.join(" -> ")
}

fn parse_content_range_total(header_value: &str) -> Option<(usize, usize, usize)> {
    let trimmed = header_value.trim();
    let without_unit = trimmed.strip_prefix("bytes ")?;
    let (range_part, total_part) = without_unit.split_once('/')?;
    let (start_text, end_text) = range_part.split_once('-')?;

    let start = start_text.trim().parse::<usize>().ok()?;
    let end = end_text.trim().parse::<usize>().ok()?;
    let total = total_part.trim().parse::<usize>().ok()?;

    if start > end || end >= total {
        return None;
    }

    Some((start, end, total))
}

fn download_audio_bytes_with_fallback(audio_url: &str) -> Result<Vec<u8>, String> {
    let audio_client = build_audio_http_client()?;

    let first_attempt = download_audio_full(&audio_client, audio_url);
    match first_attempt {
        Ok(bytes) => Ok(bytes),
        Err(AudioDownloadError::HttpStatus(status)) => {
            Err(format!("Не удалось скачать MP3 (код {status})"))
        }
        Err(AudioDownloadError::Transfer(first_reason)) => {
            logger::warn(format!(
                "Полная загрузка MP3 не удалась ({first_reason}), пробуем Range-докачку"
            ));
            match download_audio_via_range(&audio_client, audio_url) {
                Ok(bytes) => Ok(bytes),
                Err(range_reason) => {
                    // Запасная полная попытка на случай временного сетевого сбоя
                    // без поддержки HTTP Range.
                    std::thread::sleep(Duration::from_millis(250));
                    match download_audio_full(&audio_client, audio_url) {
                        Ok(bytes) => Ok(bytes),
                        Err(second_error) => {
                            let second_reason = match second_error {
                                AudioDownloadError::HttpStatus(status) => format!("код {status}"),
                                AudioDownloadError::Transfer(message) => message,
                            };
                            Err(format!(
                                "Ошибка чтения MP3-данных: {first_reason} (докачка Range: {range_reason}; повтор: {second_reason})"
                            ))
                        }
                    }
                }
            }
        }
    }
}

enum AudioDownloadError {
    HttpStatus(reqwest::StatusCode),
    Transfer(String),
}

fn download_audio_full(client: &Client, audio_url: &str) -> Result<Vec<u8>, AudioDownloadError> {
    let audio_response = client
        .get(audio_url)
        .header("Accept-Encoding", "identity")
        .header("Connection", "close")
        .send()
        .map_err(|error| AudioDownloadError::Transfer(format_error_chain(&error)))?;

    let status = audio_response.status();
    if !status.is_success() {
        return Err(AudioDownloadError::HttpStatus(status));
    }

    let expected_length = audio_response.content_length();
    let audio_bytes = audio_response
        .bytes()
        .map_err(|error| AudioDownloadError::Transfer(format_error_chain(&error)))?;

    if audio_bytes.is_empty() {
        return Err(AudioDownloadError::Transfer(
            "сервер вернул пустой MP3-ответ".to_string(),
        ));
    }

    if let Some(expected) = expected_length
        && (audio_bytes.len() as u64) < expected
    {
        let received = audio_bytes.len();
        return Err(AudioDownloadError::Transfer(format!(
            "получено только {received} из {expected} байт"
        )));
    }

    Ok(audio_bytes.to_vec())
}

fn download_audio_via_range(client: &Client, audio_url: &str) -> Result<Vec<u8>, String> {
    let mut collected_bytes = Vec::new();
    let mut offset: usize = 0;
    let mut total_size: Option<usize> = None;

    loop {
        let requested_end = match total_size {
            Some(total) => {
                if offset >= total {
                    break;
                }
                let candidate_end = offset.saturating_add(AUDIO_RANGE_CHUNK_BYTES - 1);
                candidate_end.min(total - 1)
            }
            None => offset.saturating_add(AUDIO_RANGE_CHUNK_BYTES - 1),
        };

        let range_value = format!("bytes={offset}-{requested_end}");
        let mut last_error = String::new();
        let mut received_chunk: Option<RangeDownloadChunk> = None;

        for attempt in 0..AUDIO_RANGE_MAX_RETRIES {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(200 * (attempt as u64)));
            }

            let response_result = client
                .get(audio_url)
                .header("Range", &range_value)
                .header("Accept-Encoding", "identity")
                .header("Connection", "close")
                .send();

            let response = match response_result {
                Ok(resp) => resp,
                Err(error) => {
                    last_error = format_error_chain(&error);
                    continue;
                }
            };

            let status = response.status();
            if status == reqwest::StatusCode::OK {
                match response.bytes() {
                    Ok(full_bytes) if !full_bytes.is_empty() => {
                        received_chunk = Some((full_bytes.to_vec(), None, true));
                        break;
                    }
                    Ok(_) => {
                        last_error = "сервер вернул пустой ответ (200 OK)".to_string();
                        continue;
                    }
                    Err(error) => {
                        last_error = format_error_chain(&error);
                        continue;
                    }
                }
            }

            if status != reqwest::StatusCode::PARTIAL_CONTENT {
                return Err(format!("сервер вернул код {status} на Range {range_value}"));
            }

            let content_range_header = response
                .headers()
                .get("content-range")
                .and_then(|value| value.to_str().ok())
                .map(|value| value.to_string());

            let parsed_range = match content_range_header
                .as_deref()
                .and_then(parse_content_range_total)
            {
                Some(parsed) => parsed,
                None => {
                    return Err("сервер вернул 206 без корректного Content-Range".to_string());
                }
            };

            let (start, end, total) = parsed_range;
            if start != offset {
                return Err(format!(
                    "несовпадение диапазона: ожидалось начало {offset}, получено {start}"
                ));
            }
            if total > MAX_DOWNLOAD_AUDIO_BYTES {
                return Err(format!("слишком большой аудиофайл ({total} байт)"));
            }

            let expected_chunk_len = end - start + 1;
            let chunk_bytes = match response.bytes() {
                Ok(bytes) => bytes,
                Err(error) => {
                    last_error = format_error_chain(&error);
                    continue;
                }
            };

            if chunk_bytes.len() != expected_chunk_len {
                let actual_len = chunk_bytes.len();
                last_error = format!(
                    "неполный фрагмент Range: получено {actual_len} из {expected_chunk_len} байт"
                );
                continue;
            }

            received_chunk = Some((chunk_bytes.to_vec(), Some(parsed_range), false));
            break;
        }

        let Some((chunk_bytes, parsed_range, is_full_body)) = received_chunk else {
            return Err(format!("фрагмент {range_value}: {last_error}"));
        };

        if is_full_body {
            return Ok(chunk_bytes);
        }

        let Some((_start, end, total)) = parsed_range else {
            return Err("внутренняя ошибка разбора Range".to_string());
        };

        if total_size.is_none() {
            total_size = Some(total);
            collected_bytes.reserve(total);
        }

        collected_bytes.extend_from_slice(&chunk_bytes);
        let next_offset = end + 1;
        if next_offset <= offset {
            return Err("диапазон Range не продвигается вперёд".to_string());
        }
        offset = next_offset;

        if offset >= total {
            break;
        }
    }

    if collected_bytes.is_empty() {
        return Err("докачанный аудиофайл пуст".to_string());
    }

    Ok(collected_bytes)
}

/// Разбивает текст на непустые фрагменты, каждый не длиннее `max_bytes` в UTF-8.
pub fn split_text_into_chunks(text: &str, max_bytes: usize) -> Vec<String> {
    let trimmed_input = text.trim();
    if trimmed_input.is_empty() {
        return Vec::new();
    }

    let mut chunks = Vec::new();
    let mut remaining = trimmed_input;

    while !remaining.is_empty() {
        remaining = remaining.trim_start();
        if remaining.is_empty() {
            break;
        }

        if remaining.len() <= max_bytes {
            chunks.push(remaining.to_string());
            break;
        }

        let safe_end = floor_char_boundary(remaining, max_bytes);
        let candidate = &remaining[..safe_end];
        let split_index = find_best_split_point(candidate).unwrap_or(safe_end);

        let chunk = remaining[..split_index].trim();
        if !chunk.is_empty() {
            chunks.push(chunk.to_string());
        }

        remaining = &remaining[split_index..];
    }

    chunks
}

fn floor_char_boundary(text: &str, max_bytes: usize) -> usize {
    let mut index = max_bytes.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn find_best_split_point(candidate: &str) -> Option<usize> {
    if let Some(newline_pos) = candidate.rfind('\n')
        && newline_pos > 0
    {
        return Some(newline_pos + 1);
    }

    let sentence_endings = [". ", "! ", "? ", "; ", "… "];
    let mut best_sentence_split: Option<usize> = None;

    for ending in sentence_endings {
        if let Some(position) = candidate.rfind(ending) {
            let end_index = position + ending.len();
            if best_sentence_split.is_none_or(|current| end_index > current) {
                best_sentence_split = Some(end_index);
            }
        }
    }

    if let Some(split_index) = best_sentence_split
        && split_index >= candidate.len() / 3
    {
        return Some(split_index);
    }

    if let Some(space_pos) = candidate.rfind(char::is_whitespace)
        && space_pos > 0
    {
        return Some(space_pos + 1);
    }

    None
}

/// Синтезирует речь для выбранного голоса и текста произвольной длины.
pub fn synthesize_speech<F>(
    voice: &VoiceInfo,
    text: &str,
    mut on_progress: F,
) -> Result<Vec<u8>, String>
where
    F: FnMut(usize, usize),
{
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("Введите текст для озвучки".to_string());
    }

    if voice.provider == TtsProvider::HuggingFace {
        on_progress(1, 1);
        let installed_models = list_installed_models();
        let target_model = installed_models
            .into_iter()
            .find(|model| model.id == voice.vid)
            .ok_or_else(|| {
                format!(
                    "Локальная модель '{}' не найдена на диске. Откройте менеджер Hugging Face и скачайте её.",
                    voice.name
                )
            })?;
        return synthesize_with_piper(&target_model, trimmed);
    }

    if voice.provider == TtsProvider::EspeakNg {
        on_progress(1, 1);
        return synthesize_with_espeak(&voice.vid, trimmed);
    }

    let chunk_limit = voice.provider.max_chunk_bytes().unwrap_or(MAX_CHUNK_BYTES);
    let chunks = split_text_into_chunks(trimmed, chunk_limit);
    if chunks.is_empty() {
        return Err("Введите текст для озвучки".to_string());
    }

    let client = build_http_client()?;
    let total_chunks = chunks.len();
    let mut merged_mp3: Vec<u8> = Vec::new();

    for (index, chunk_text) in chunks.iter().enumerate() {
        let current_number = index + 1;
        on_progress(current_number, total_chunks);

        let chunk_mp3 = if voice.provider == TtsProvider::GoogleDirect {
            request_google_direct_chunk(&client, &voice.vid, chunk_text)?
        } else {
            let service_name = voice.provider.lazypy_service_name().ok_or_else(|| {
                format!(
                    "Провайдер {} не поддерживает онлайн-синтез",
                    voice.provider.display_name()
                )
            })?;
            request_lazypy_chunk(&client, service_name, &voice.vid, chunk_text)?
        };

        if index == 0 {
            merged_mp3.extend_from_slice(&chunk_mp3);
        } else {
            let stripped_frames = strip_id3v2_header(&chunk_mp3);
            merged_mp3.extend_from_slice(stripped_frames);
        }
    }

    if merged_mp3.is_empty() {
        return Err("Сервер вернул пустой аудиофайл".to_string());
    }

    Ok(merged_mp3)
}

fn request_google_direct_chunk(
    client: &Client,
    lang_code: &str,
    text: &str,
) -> Result<Vec<u8>, String> {
    let response = client
        .get("https://translate.google.com/translate_tts")
        .query(&[
            ("ie", "UTF-8"),
            ("q", text),
            ("tl", lang_code),
            ("client", "tw-ob"),
        ])
        .header(
            "User-Agent",
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36",
        )
        .header("Accept-Encoding", "identity")
        .send()
        .map_err(|error| format!("Ошибка сети Google TTS: {}", format_error_chain(&error)))?;

    if !response.status().is_success() {
        let status = response.status();
        return Err(format!("Google TTS вернул код {status}"));
    }

    let bytes = response.bytes().map_err(|error| {
        format!(
            "Ошибка чтения аудио Google TTS: {}",
            format_error_chain(&error)
        )
    })?;

    if bytes.is_empty() {
        return Err("Google TTS вернул пустой ответ".to_string());
    }

    Ok(bytes.to_vec())
}

fn request_lazypy_chunk(
    client: &Client,
    service_name: &str,
    voice_id: &str,
    text: &str,
) -> Result<Vec<u8>, String> {
    let form_fields = [
        ("service", service_name),
        ("voice", voice_id),
        ("text", text),
    ];

    let response = client
        .post(TTS_REQUEST_URL)
        .header("Accept-Encoding", "identity")
        .form(&form_fields)
        .send()
        .map_err(|error| {
            format!(
                "Ошибка сети при запросе озвучки ({service_name}): {}",
                format_error_chain(&error)
            )
        })?;

    if !response.status().is_success() {
        let status = response.status();
        return Err(format!(
            "Сервер озвучки ({service_name}) вернул код {status}"
        ));
    }

    let api_response: TtsApiResponse = response.json().map_err(|error| {
        format!(
            "Некорректный ответ сервера озвучки ({service_name}): {}",
            format_error_chain(&error)
        )
    })?;

    if !api_response.success {
        let reason = api_response
            .error_msg
            .unwrap_or_else(|| "неизвестная ошибка сервиса".to_string());
        return Err(format!(
            "Сервис {service_name} не смог озвучить текст: {reason}"
        ));
    }

    let audio_url = api_response
        .audio_url
        .filter(|url| !url.is_empty())
        .ok_or_else(|| format!("Сервис {service_name} не вернул ссылку на аудиофайл"))?;

    download_audio_bytes_with_fallback(&audio_url)
}

/// Убирает начальный ID3v2-заголовок, чтобы склейка MP3-частей была чистой.
fn strip_id3v2_header(mp3_bytes: &[u8]) -> &[u8] {
    if mp3_bytes.len() < 10 {
        return mp3_bytes;
    }

    let has_id3_magic = &mp3_bytes[0..3] == b"ID3";
    if !has_id3_magic {
        return mp3_bytes;
    }

    let byte_0 = (mp3_bytes[6] & 0x7F) as usize;
    let byte_1 = (mp3_bytes[7] & 0x7F) as usize;
    let byte_2 = (mp3_bytes[8] & 0x7F) as usize;
    let byte_3 = (mp3_bytes[9] & 0x7F) as usize;
    let tag_body_size = (byte_0 << 21) | (byte_1 << 14) | (byte_2 << 7) | byte_3;

    let total_header_size = 10 + tag_body_size;
    if total_header_size >= mp3_bytes.len() {
        return mp3_bytes;
    }

    &mp3_bytes[total_header_size..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_voices_include_multiple_providers_and_maxim_first() {
        let voices = load_default_voices();
        assert!(voices.len() >= 65);
        assert_eq!(voices[0].vid, "Maxim");
        assert_eq!(voices[0].provider, TtsProvider::Streamlabs);
        assert_eq!(voices[1].vid, "Tatyana");

        let russian_count = voices.iter().filter(|voice| voice.is_russian()).count();
        assert!(russian_count >= 10);
    }

    #[test]
    fn split_cyrillic_text_respects_byte_limit() {
        let sentence = "Привет, это проверка разбиения длинного русского текста на части. ";
        let long_text = sentence.repeat(12);
        let chunks = split_text_into_chunks(&long_text, MAX_CHUNK_BYTES);

        assert!(chunks.len() >= 3);
        for chunk in &chunks {
            assert!(!chunk.is_empty());
            assert!(chunk.len() <= MAX_CHUNK_BYTES);
        }
    }

    #[test]
    fn strip_id3v2_removes_header() {
        let mut sample = Vec::new();
        sample.extend_from_slice(b"ID3");
        sample.extend_from_slice(&[4, 0, 0]);
        sample.extend_from_slice(&[0, 0, 0, 4]);
        sample.extend_from_slice(&[1, 2, 3, 4]);
        sample.extend_from_slice(&[0xFF, 0xF3, 0x44, 0xC4]);

        let stripped = strip_id3v2_header(&sample);
        assert_eq!(stripped, &[0xFF, 0xF3, 0x44, 0xC4]);
    }

    #[test]
    fn parse_content_range_parses_valid_and_rejects_invalid() {
        assert_eq!(
            parse_content_range_total("bytes 0-12287/22300"),
            Some((0, 12287, 22300))
        );
        assert_eq!(
            parse_content_range_total("bytes 12288-22299/22300"),
            Some((12288, 22299, 22300))
        );
        assert_eq!(parse_content_range_total("bytes 10-5/20"), None);
        assert_eq!(parse_content_range_total("bytes 0-20/20"), None);
        assert_eq!(parse_content_range_total("bytes */20"), None);
    }
}
