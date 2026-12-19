#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod espeak;
mod ffmpeg;
mod huggingface;
mod logger;
mod tts;

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;

use chrono::Local;
use eframe::egui;

use crate::audio::{
    check_ffmpeg_availability, convert_audio_to_format, describe_audio_bytes, is_default_speed,
    normalize_playback_speed, AudioFormat, AudioPlayer,
};
use crate::huggingface::{
    delete_installed_model, download_hf_model, fetch_piper_voices_catalog, inspect_hf_repo_models,
    list_installed_models, search_hf_tts_repos, HfModelEntry, HfRepoSummary,
};
use crate::tts::{
    fetch_online_voices, load_default_voices, load_huggingface_voices,
    sort_voices_with_maxim_first, split_text_into_chunks, synthesize_speech, TtsProvider,
    VoiceInfo,
};

const APP_NAME: &str = "OpenSpeech";
const MAX_HISTORY_ITEMS: usize = 20;

enum WorkerEvent {
    VoicesLoaded(Result<Vec<VoiceInfo>, String>),
    SynthesisProgress {
        current_chunk: usize,
        total_chunks: usize,
    },
    SynthesisFinished {
        voice_key: String,
        voice_name: String,
        text: String,
        result: Result<Vec<u8>, String>,
    },
}

enum HfWorkerEvent {
    CatalogLoaded(Result<Vec<HfModelEntry>, String>),
    RepoModelsLoaded {
        repo_id: String,
        result: Result<Vec<HfModelEntry>, String>,
    },
    ReposSearched(Result<Vec<HfRepoSummary>, String>),
    DownloadStatus(String),
    ModelDownloaded {
        model_id: String,
        model_name: String,
        result: Result<(), String>,
    },
}

struct HistoryEntry {
    timestamp: String,
    voice_key: String,
    voice_name: String,
    text: String,
    audio_bytes: Vec<u8>,
}

struct OpenSpeechApp {
    voices: Vec<VoiceInfo>,
    selected_voice_key: String,
    favorite_voices: HashSet<String>,
    search_query: String,
    selected_language_filter: String,
    selected_provider_filter: Option<TtsProvider>,
    only_favorites: bool,

    input_text: String,
    volume: f32,
    speed: f32,
    dark_theme: bool,

    status_message: String,
    is_error_status: bool,
    is_synthesizing: bool,
    is_refreshing_voices: bool,
    is_saving: bool,

    last_audio: Option<Vec<u8>>,
    last_audio_voice: String,
    last_synthesized_key: Option<(String, String)>,
    export_format: AudioFormat,
    history: Vec<HistoryEntry>,

    audio_player: Option<AudioPlayer>,
    worker_rx: Option<Receiver<WorkerEvent>>,
    save_rx: Option<Receiver<Result<Option<String>, String>>>,

    // Менеджер моделей Hugging Face
    show_hf_window: bool,
    hf_catalog: Vec<HfModelEntry>,
    hf_catalog_loaded: bool,
    hf_search_query: String,
    hf_language_filter: String,
    hf_custom_repo_input: String,
    hf_hub_search_query: String,
    hf_hub_repos: Vec<HfRepoSummary>,
    hf_custom_models: Vec<HfModelEntry>,
    hf_busy_message: Option<String>,
    hf_status_message: String,
    hf_is_error: bool,
    hf_downloading_id: Option<String>,
    hf_rx: Option<Receiver<HfWorkerEvent>>,

    screenshot_path: Option<String>,
    screenshot_requested: bool,
    frames_rendered: u32,
}

impl OpenSpeechApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_cyrillic_fonts(&cc.egui_ctx);
        apply_theme(&cc.egui_ctx, true);

        let voices = load_default_voices();
        let mut favorite_voices = HashSet::new();
        favorite_voices.insert("streamlabs:Maxim".to_string());
        favorite_voices.insert("streamlabs:Tatyana".to_string());
        favorite_voices.insert("bing:ru-RU-DmitryNeural".to_string());
        favorite_voices.insert("bing:ru-RU-SvetlanaNeural".to_string());

        let (audio_player, initial_status, is_error) = match AudioPlayer::try_new() {
            Ok(player) => {
                logger::info("Аудиоустройство успешно инициализировано");
                (
                    Some(player),
                    "Готово. Выбран голос: Maxim (Бот Максим)".to_string(),
                    false,
                )
            }
            Err(error) => {
                logger::error(format!("Ошибка инициализации аудиоустройства: {error}"));
                (None, error, true)
            }
        };

        let screenshot_path = std::env::var("OPENSPEECH_SCREENSHOT").ok();
        let initial_text = load_saved_text();

        Self {
            voices,
            selected_voice_key: "streamlabs:Maxim".to_string(),
            favorite_voices,
            search_query: String::new(),
            selected_language_filter: "Все".to_string(),
            selected_provider_filter: None,
            only_favorites: false,
            input_text: initial_text,
            volume: 1.0,
            speed: 1.0,
            dark_theme: true,
            status_message: initial_status,
            is_error_status: is_error,
            is_synthesizing: false,
            is_refreshing_voices: false,
            is_saving: false,
            last_audio: None,
            last_audio_voice: "Maxim".to_string(),
            last_synthesized_key: None,
            export_format: AudioFormat::Opus,
            history: Vec::new(),
            audio_player,
            worker_rx: None,
            save_rx: None,
            show_hf_window: false,
            hf_catalog: Vec::new(),
            hf_catalog_loaded: false,
            hf_search_query: String::new(),
            hf_language_filter: "Русский".to_string(),
            hf_custom_repo_input: String::new(),
            hf_hub_search_query: "piper".to_string(),
            hf_hub_repos: Vec::new(),
            hf_custom_models: Vec::new(),
            hf_busy_message: None,
            hf_status_message: "Выберите модель из каталога или укажите репозиторий Hugging Face."
                .to_string(),
            hf_is_error: false,
            hf_downloading_id: None,
            hf_rx: None,
            screenshot_path,
            screenshot_requested: false,
            frames_rendered: 0,
        }
    }

    fn selected_voice(&self) -> Option<&VoiceInfo> {
        self.voices
            .iter()
            .find(|voice| voice.unique_key() == self.selected_voice_key)
    }

    fn available_languages(&self) -> Vec<String> {
        let mut languages: Vec<String> = Vec::new();
        for voice in &self.voices {
            let display_name = voice.language_display();
            if !languages.contains(&display_name) {
                languages.push(display_name);
            }
        }
        languages.sort();
        languages.insert(0, "Все".to_string());
        languages
    }

    fn available_hf_languages(&self) -> Vec<String> {
        let mut languages: Vec<String> = Vec::new();
        for model in &self.hf_catalog {
            if !languages.contains(&model.language_display) {
                languages.push(model.language_display.clone());
            }
        }
        languages.sort();
        languages.insert(0, "Все".to_string());
        languages
    }

    fn is_same_as_last_synthesized(&self) -> bool {
        let Some((last_voice, last_text)) = &self.last_synthesized_key else {
            return false;
        };
        last_voice == &self.selected_voice_key && last_text == self.input_text.trim()
    }

    fn sync_huggingface_voices(&mut self) {
        self.voices
            .retain(|voice| voice.provider != TtsProvider::HuggingFace);
        self.voices.extend(load_huggingface_voices());
        sort_voices_with_maxim_first(&mut self.voices);
    }

    fn start_synthesis(&mut self, ctx: &egui::Context) {
        if self.is_synthesizing {
            return;
        }

        let trimmed = self.input_text.trim();
        if trimmed.is_empty() {
            self.set_error("Введите текст для озвучки");
            return;
        }

        if self.is_same_as_last_synthesized() {
            self.set_info("Голос и текст не изменились — используйте Play сверху или измените ввод");
            return;
        }

        let Some(voice) = self.selected_voice().cloned() else {
            self.set_error("Выбранный голос не найден");
            return;
        };

        let voice_key = voice.unique_key();
        let voice_name = voice.display_title();
        let text_to_speak = trimmed.to_string();

        let (tx, rx) = mpsc::channel();
        self.worker_rx = Some(rx);
        self.is_synthesizing = true;
        self.set_info(format!("Запрос озвучки ({voice_name})..."));
        logger::info(format!(
            "Старт синтеза: provider={}, voice={voice_key} ({voice_name}), chars={}, bytes={}",
            voice.provider.id(),
            text_to_speak.chars().count(),
            text_to_speak.len()
        ));

        let repaint_ctx = ctx.clone();
        thread::spawn(move || {
            let result = synthesize_speech(&voice, &text_to_speak, |current, total| {
                let _ = tx.send(WorkerEvent::SynthesisProgress {
                    current_chunk: current,
                    total_chunks: total,
                });
                repaint_ctx.request_repaint();
            });

            let _ = tx.send(WorkerEvent::SynthesisFinished {
                voice_key,
                voice_name,
                text: text_to_speak,
                result,
            });
            repaint_ctx.request_repaint();
        });
    }

    fn start_refresh_voices(&mut self, ctx: &egui::Context) {
        if self.is_refreshing_voices || self.is_synthesizing {
            return;
        }

        let (tx, rx) = mpsc::channel();
        self.worker_rx = Some(rx);
        self.is_refreshing_voices = true;
        self.set_info("Обновление списка голосов со всех бесплатных API...");

        let repaint_ctx = ctx.clone();
        thread::spawn(move || {
            let result = fetch_online_voices();
            let _ = tx.send(WorkerEvent::VoicesLoaded(result));
            repaint_ctx.request_repaint();
        });
    }

    fn start_load_hf_catalog(&mut self, ctx: &egui::Context) {
        if self.hf_busy_message.is_some() {
            return;
        }

        let (tx, rx) = mpsc::channel();
        self.hf_rx = Some(rx);
        self.hf_busy_message = Some("Загрузка каталога Hugging Face (rhasspy/piper-voices)...".to_string());
        self.hf_is_error = false;

        let repaint_ctx = ctx.clone();
        thread::spawn(move || {
            let result = fetch_piper_voices_catalog();
            let _ = tx.send(HfWorkerEvent::CatalogLoaded(result));
            repaint_ctx.request_repaint();
        });
    }

    fn start_search_hf_repos(&mut self, ctx: &egui::Context) {
        if self.hf_busy_message.is_some() {
            return;
        }

        let query = self.hf_hub_search_query.clone();
        let (tx, rx) = mpsc::channel();
        self.hf_rx = Some(rx);
        self.hf_busy_message = Some("Поиск репозиториев на Hugging Face Hub...".to_string());
        self.hf_is_error = false;

        let repaint_ctx = ctx.clone();
        thread::spawn(move || {
            let result = search_hf_tts_repos(&query);
            let _ = tx.send(HfWorkerEvent::ReposSearched(result));
            repaint_ctx.request_repaint();
        });
    }

    fn start_inspect_hf_repo(&mut self, ctx: &egui::Context, repo_id: String) {
        if self.hf_busy_message.is_some() {
            return;
        }

        let (tx, rx) = mpsc::channel();
        self.hf_rx = Some(rx);
        self.hf_busy_message = Some(format!("Проверка моделей в {repo_id}..."));
        self.hf_is_error = false;

        let repaint_ctx = ctx.clone();
        thread::spawn(move || {
            let result = inspect_hf_repo_models(&repo_id);
            let _ = tx.send(HfWorkerEvent::RepoModelsLoaded { repo_id, result });
            repaint_ctx.request_repaint();
        });
    }

    fn start_download_hf_model(&mut self, ctx: &egui::Context, entry: HfModelEntry) {
        if self.hf_busy_message.is_some() {
            return;
        }

        let model_id = entry.id.clone();
        let model_name = entry.name.clone();
        let (tx, rx) = mpsc::channel();
        self.hf_rx = Some(rx);
        self.hf_downloading_id = Some(model_id.clone());
        self.hf_busy_message = Some(format!("Подготовка загрузки {model_name}..."));
        self.hf_is_error = false;

        let repaint_ctx = ctx.clone();
        thread::spawn(move || {
            let result = download_hf_model(&entry, |status_text| {
                let _ = tx.send(HfWorkerEvent::DownloadStatus(status_text));
                repaint_ctx.request_repaint();
            })
            .map(|_| ());

            let _ = tx.send(HfWorkerEvent::ModelDownloaded {
                model_id,
                model_name,
                result,
            });
            repaint_ctx.request_repaint();
        });
    }

    fn poll_worker_events(&mut self) {
        let Some(rx) = &self.worker_rx else {
            return;
        };

        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }

        let mut should_clear_receiver = false;

        for event in events {
            match event {
                WorkerEvent::VoicesLoaded(result) => {
                    self.is_refreshing_voices = false;
                    should_clear_receiver = true;
                    match result {
                        Ok(loaded_voices) => {
                            let count = loaded_voices.len();
                            self.voices = loaded_voices;
                            self.set_info(format!("Список голосов обновлён: доступно {count}"));
                        }
                        Err(error) => {
                            self.set_error(error);
                        }
                    }
                }
                WorkerEvent::SynthesisProgress {
                    current_chunk,
                    total_chunks,
                } => {
                    if total_chunks > 1 {
                        self.set_info(format!(
                            "Генерация части {current_chunk} из {total_chunks}..."
                        ));
                    } else {
                        self.set_info("Генерация аудио...");
                    }
                }
                WorkerEvent::SynthesisFinished {
                    voice_key,
                    voice_name,
                    text,
                    result,
                } => {
                    self.is_synthesizing = false;
                    should_clear_receiver = true;

                    match result {
                        Ok(audio_bytes) => {
                            let byte_size = audio_bytes.len();
                            logger::info(format!(
                                "Синтез завершён: voice={voice_key}, аудио={}",
                                describe_audio_bytes(&audio_bytes)
                            ));
                            self.last_audio = Some(audio_bytes.clone());
                            self.last_audio_voice = voice_name.clone();
                            self.last_synthesized_key = Some((voice_key.clone(), text.clone()));

                            let entry = HistoryEntry {
                                timestamp: Local::now().format("%H:%M:%S").to_string(),
                                voice_key,
                                voice_name: voice_name.clone(),
                                text,
                                audio_bytes: audio_bytes.clone(),
                            };
                            self.history.insert(0, entry);
                            if self.history.len() > MAX_HISTORY_ITEMS {
                                self.history.truncate(MAX_HISTORY_ITEMS);
                            }

                            self.play_audio_bytes(audio_bytes, &format!("{voice_name} ({byte_size} Б)"));
                        }
                        Err(error) => {
                            self.set_error(error);
                        }
                    }
                }
            }
        }

        if should_clear_receiver {
            self.worker_rx = None;
        }
    }

    fn poll_hf_events(&mut self) {
        let Some(rx) = &self.hf_rx else {
            return;
        };

        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }

        let mut should_clear = false;

        for event in events {
            match event {
                HfWorkerEvent::CatalogLoaded(result) => {
                    self.hf_busy_message = None;
                    should_clear = true;
                    match result {
                        Ok(entries) => {
                            let count = entries.len();
                            self.hf_catalog = entries;
                            self.hf_catalog_loaded = true;
                            self.hf_status_message =
                                format!("Каталог Hugging Face загружен: {count} моделей Piper.");
                            self.hf_is_error = false;
                        }
                        Err(error) => {
                            self.hf_status_message = error;
                            self.hf_is_error = true;
                        }
                    }
                }
                HfWorkerEvent::ReposSearched(result) => {
                    self.hf_busy_message = None;
                    should_clear = true;
                    match result {
                        Ok(repos) => {
                            let count = repos.len();
                            self.hf_hub_repos = repos;
                            self.hf_status_message = format!("Найдено репозиториев: {count}.");
                            self.hf_is_error = false;
                        }
                        Err(error) => {
                            self.hf_status_message = error;
                            self.hf_is_error = true;
                        }
                    }
                }
                HfWorkerEvent::RepoModelsLoaded { repo_id, result } => {
                    self.hf_busy_message = None;
                    should_clear = true;
                    match result {
                        Ok(entries) => {
                            let count = entries.len();
                            self.hf_custom_models = entries;
                            self.hf_status_message =
                                format!("В {repo_id} найдено моделей: {count}.");
                            self.hf_is_error = false;
                        }
                        Err(error) => {
                            self.hf_custom_models.clear();
                            self.hf_status_message = error;
                            self.hf_is_error = true;
                        }
                    }
                }
                HfWorkerEvent::DownloadStatus(message) => {
                    self.hf_busy_message = Some(message);
                }
                HfWorkerEvent::ModelDownloaded {
                    model_id,
                    model_name,
                    result,
                } => {
                    self.hf_busy_message = None;
                    self.hf_downloading_id = None;
                    should_clear = true;
                    match result {
                        Ok(()) => {
                            self.sync_huggingface_voices();
                            self.selected_voice_key = format!("huggingface:{model_id}");
                            self.hf_status_message =
                                format!("Модель '{model_name}' скачана и выбрана для озвучки.");
                            self.hf_is_error = false;
                            self.set_info(format!("Скачана модель Hugging Face: {model_name}"));
                        }
                        Err(error) => {
                            self.hf_status_message = error;
                            self.hf_is_error = true;
                        }
                    }
                }
            }
        }

        if should_clear {
            self.hf_rx = None;
        }
    }

    fn play_audio_bytes(&mut self, audio_bytes: Vec<u8>, label: &str) {
        let Some(player) = &mut self.audio_player else {
            self.set_error("Аудиоустройство недоступно, но файл можно сохранить");
            return;
        };

        match player.play(audio_bytes, self.volume, self.speed) {
            Ok(()) => {
                self.set_info(format!("Воспроизведение: {label}"));
            }
            Err(error) => {
                self.set_error(error);
            }
        }
    }

    fn stop_playback(&mut self) {
        if let Some(player) = &mut self.audio_player {
            player.stop();
        }
        self.set_info("Воспроизведение остановлено");
    }

    fn save_audio_dialog(
        &mut self,
        ctx: &egui::Context,
        audio_bytes: Vec<u8>,
        voice_name: String,
        format: AudioFormat,
        speed: f32,
    ) {
        if self.is_saving {
            return;
        }

        let safe_speed = normalize_playback_speed(speed);
        let (tx, rx) = mpsc::channel();
        self.save_rx = Some(rx);
        self.is_saving = true;
        if is_default_speed(safe_speed) {
            self.set_info(format!("Сохранение в {}...", format.label()));
        } else {
            self.set_info(format!(
                "Сохранение в {} (скорость {safe_speed:.2}x)...",
                format.label()
            ));
        }

        logger::info(format!(
            "Запрос сохранения файла: voice='{voice_name}', format={}, speed={safe_speed:.2}x, исходное аудио={}",
            format.label(),
            describe_audio_bytes(&audio_bytes)
        ));

        let repaint_ctx = ctx.clone();
        thread::spawn(move || {
            let timestamp = Local::now().format("%Y%m%d_%H%M%S");
            let extension = format.extension();
            let safe_voice: String = voice_name
                .chars()
                .map(|ch| if ch.is_ascii_alphanumeric() || ch == '-' { ch } else { '_' })
                .collect();
            let default_filename = if is_default_speed(safe_speed) {
                format!("OpenSpeech_{safe_voice}_{timestamp}.{extension}")
            } else {
                format!("OpenSpeech_{safe_voice}_{safe_speed:.2}x_{timestamp}.{extension}")
            };

            let selected_path = rfd::FileDialog::new()
                .set_file_name(&default_filename)
                .add_filter(format.filter_name(), &[extension])
                .save_file();

            let result = match selected_path {
                None => {
                    logger::info("Диалог сохранения отменён пользователем");
                    Ok(None)
                }
                Some(raw_path) => {
                    let final_path = ensure_file_extension(raw_path, extension);
                    logger::info(format!(
                        "Выбран путь для сохранения: {}",
                        final_path.display()
                    ));
                    match convert_audio_to_format(&audio_bytes, format, safe_speed) {
                        Err(error) => {
                            logger::error(format!("Ошибка конвертации перед сохранением: {error}"));
                            Err(error)
                        }
                        Ok(converted_bytes) => {
                            match write_audio_file_verified(&final_path, &converted_bytes) {
                                Ok(written_size) => {
                                    logger::info(format!(
                                        "Файл успешно сохранён и проверен: {} ({written_size} Б)",
                                        final_path.display()
                                    ));
                                    Ok(Some(final_path.display().to_string()))
                                }
                                Err(error) => {
                                    logger::error(format!(
                                        "Ошибка записи файла ({}): {error}",
                                        final_path.display()
                                    ));
                                    Err(error)
                                }
                            }
                        }
                    }
                }
            };

            let _ = tx.send(result);
            repaint_ctx.request_repaint();
        });
    }

    fn poll_save_events(&mut self) {
        let Some(rx) = &self.save_rx else {
            return;
        };

        let Ok(result) = rx.try_recv() else {
            return;
        };

        self.is_saving = false;
        self.save_rx = None;

        match result {
            Ok(Some(saved_path)) => {
                self.set_info(format!("Файл сохранён: {saved_path}"));
            }
            Ok(None) => {
                self.set_info("Сохранение отменено");
            }
            Err(error) => {
                self.set_error(error);
            }
        }
    }

    fn set_info(&mut self, message: impl Into<String>) {
        let text = message.into();
        logger::info(&text);
        self.status_message = text;
        self.is_error_status = false;
    }

    fn set_error(&mut self, message: impl Into<String>) {
        let text = message.into();
        logger::error(&text);
        self.status_message = text;
        self.is_error_status = true;
    }

    fn render_top_bar(&mut self, ctx: &egui::Context) {
        let is_playing = self
            .audio_player
            .as_ref()
            .is_some_and(AudioPlayer::is_playing);
        let has_last_audio = self.last_audio.is_some();

        egui::TopBottomPanel::top("top_bar")
            .exact_height(46.0)
            .show(ctx, |ui| {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.heading(APP_NAME);
                    ui.separator();

                    let play_response = draw_icon_button(ui, has_last_audio, IconKind::Play)
                        .on_hover_text("Воспроизвести последнюю запись");
                    if play_response.clicked() {
                        if let Some(bytes) = self.last_audio.clone() {
                            let voice_label = self.last_audio_voice.clone();
                            self.play_audio_bytes(bytes, &voice_label);
                        }
                    }

                    let stop_response = draw_icon_button(ui, is_playing, IconKind::Stop)
                        .on_hover_text("Остановить воспроизведение");
                    if stop_response.clicked() {
                        self.stop_playback();
                    }

                    ui.separator();

                    let current_voice_label = self
                        .selected_voice()
                        .map(|voice| format!("Голос: {} ({})", voice.display_title(), voice.subtitle()))
                        .unwrap_or_else(|| format!("Голос: {}", self.selected_voice_key));
                    ui.label(current_voice_label);

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let theme_label = if self.dark_theme {
                            "Светлая тема"
                        } else {
                            "Тёмная тема"
                        };
                        if ui.button(theme_label).clicked() {
                            self.dark_theme = !self.dark_theme;
                            apply_theme(ctx, self.dark_theme);
                        }

                        if ui.button("Модели Hugging Face…").clicked() {
                            self.show_hf_window = true;
                            if !self.hf_catalog_loaded {
                                self.start_load_hf_catalog(ctx);
                            }
                        }

                        let refresh_enabled = !self.is_refreshing_voices && !self.is_synthesizing;
                        if ui
                            .add_enabled(refresh_enabled, egui::Button::new("Обновить голоса"))
                            .clicked()
                        {
                            self.start_refresh_voices(ctx);
                        }
                    });
                });
            });
    }

    fn render_status_bar(&mut self, ctx: &egui::Context) {
        let provider_label = self
            .selected_voice()
            .map(|voice| voice.provider.display_name())
            .unwrap_or("Streamlabs (Polly)");
        let logs_tooltip = logger::log_dir_path()
            .map(|path| format!("Открыть папку с логами: {}", path.display()))
            .unwrap_or_else(|| "Открыть папку с логами".to_string());
        let mut open_logs_clicked = false;

        egui::TopBottomPanel::bottom("status_bar")
            .exact_height(30.0)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if self.is_synthesizing || self.is_refreshing_voices || self.hf_busy_message.is_some() {
                        ui.spinner();
                    }

                    let text_color = if self.is_error_status {
                        egui::Color32::from_rgb(230, 95, 95)
                    } else {
                        ui.visuals().text_color()
                    };

                    ui.colored_label(text_color, &self.status_message);

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("Папка логов")
                            .on_hover_text(logs_tooltip)
                            .clicked()
                        {
                            open_logs_clicked = true;
                        }
                        ui.separator();
                        ui.weak(format!("Источник: {provider_label} · Ctrl+Enter — озвучить"));
                    });
                });
            });

        if open_logs_clicked {
            match logger::open_logs_dir() {
                Ok(path) => {
                    self.set_info(format!("Открыта папка логов: {}", path.display()));
                }
                Err(error) => {
                    self.set_error(error);
                }
            }
        }
    }

    fn render_voices_sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("voices_panel")
            .default_width(295.0)
            .min_width(240.0)
            .max_width(380.0)
            .show(ctx, |ui| {
                ui.add_space(6.0);
                ui.label(egui::RichText::new("Голоса").strong().size(15.0));
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .hint_text("Поиск по имени или языку...")
                            .desired_width(f32::INFINITY),
                    );
                });

                ui.add_space(4.0);

                let languages = self.available_languages();
                ui.horizontal(|ui| {
                    ui.label("Язык:");
                    egui::ComboBox::from_id_salt("language_filter")
                        .selected_text(&self.selected_language_filter)
                        .width(175.0)
                        .show_ui(ui, |ui| {
                            for language in languages {
                                ui.selectable_value(
                                    &mut self.selected_language_filter,
                                    language.clone(),
                                    language,
                                );
                            }
                        });
                });

                let provider_text = match self.selected_provider_filter {
                    None => "Все",
                    Some(provider) => provider.display_name(),
                };
                ui.horizontal(|ui| {
                    ui.label("Источник:");
                    egui::ComboBox::from_id_salt("provider_filter")
                        .selected_text(provider_text)
                        .width(175.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.selected_provider_filter, None, "Все");
                            for provider in TtsProvider::ALL {
                                ui.selectable_value(
                                    &mut self.selected_provider_filter,
                                    Some(provider),
                                    provider.display_name(),
                                );
                            }
                        });
                });

                ui.checkbox(&mut self.only_favorites, "Только избранные");
                ui.separator();

                let query_lower = self.search_query.trim().to_lowercase();
                let language_filter = self.selected_language_filter.clone();
                let provider_filter = self.selected_provider_filter;
                let only_favorites = self.only_favorites;

                let filtered_indices: Vec<usize> = self
                    .voices
                    .iter()
                    .enumerate()
                    .filter(|(_, voice)| {
                        if only_favorites && !self.favorite_voices.contains(&voice.unique_key()) {
                            return false;
                        }
                        if let Some(target_provider) = provider_filter {
                            if voice.provider != target_provider {
                                return false;
                            }
                        }
                        if language_filter != "Все" && voice.language_display() != language_filter {
                            return false;
                        }
                        if query_lower.is_empty() {
                            return true;
                        }
                        let name_match = voice.name.to_lowercase().contains(&query_lower);
                        let lang_match = voice
                            .language_display()
                            .to_lowercase()
                            .contains(&query_lower);
                        let raw_lang_match = voice.lang.to_lowercase().contains(&query_lower);
                        let provider_match = voice
                            .provider
                            .display_name()
                            .to_lowercase()
                            .contains(&query_lower);
                        name_match || lang_match || raw_lang_match || provider_match
                    })
                    .map(|(index, _)| index)
                    .collect();

                ui.weak(format!("Найдено: {}", filtered_indices.len()));
                ui.add_space(4.0);

                let mut toggle_favorite_key: Option<String> = None;

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for index in filtered_indices {
                            let voice = &self.voices[index];
                            let voice_key = voice.unique_key();
                            let display_name = voice.display_title();
                            let voice_subtitle = voice.subtitle();
                            let is_selected = self.selected_voice_key == voice_key;
                            let is_favorite = self.favorite_voices.contains(&voice_key);

                            ui.horizontal(|ui| {
                                let star_text = if is_favorite { "★" } else { "☆" };
                                if ui.small_button(star_text).clicked() {
                                    toggle_favorite_key = Some(voice_key.clone());
                                }

                                let item_label = format!("{display_name}\n{voice_subtitle}");
                                let selectable = ui.selectable_label(is_selected, item_label);
                                if selectable.clicked() {
                                    self.selected_voice_key = voice_key.clone();
                                    self.set_info(format!("Выбран голос: {display_name}"));
                                }
                            });
                        }
                    });

                if let Some(key) = toggle_favorite_key {
                    if self.favorite_voices.contains(&key) {
                        self.favorite_voices.remove(&key);
                    } else {
                        self.favorite_voices.insert(key);
                    }
                }
            });
    }

    fn render_main_panel(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(6.0);

            let selected_provider = self
                .selected_voice()
                .map(|voice| voice.provider)
                .unwrap_or(TtsProvider::Streamlabs);

            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Текст для озвучки").strong().size(15.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Очистить").clicked() {
                        self.input_text.clear();
                        save_last_text(&self.input_text);
                    }

                    let char_count = self.input_text.chars().count();
                    let parts_text = match selected_provider.max_chunk_bytes() {
                        None => "Частей: 1 (локально)".to_string(),
                        Some(limit) => {
                            let count = split_text_into_chunks(&self.input_text, limit).len();
                            format!("Частей: {count}")
                        }
                    };
                    ui.weak(format!("Символов: {char_count} · {parts_text}"));
                });
            });

            ui.add_space(4.0);

            let editor_height = (ui.available_height() * 0.45).clamp(130.0, 280.0);
            let mut text_changed = false;
            egui::ScrollArea::vertical()
                .id_salt("text_input_scroll")
                .max_height(editor_height)
                .show(ui, |ui| {
                    let response = ui.add_sized(
                        [ui.available_width(), editor_height],
                        egui::TextEdit::multiline(&mut self.input_text)
                            .hint_text("Введите или вставьте текст...")
                            .desired_width(f32::INFINITY),
                    );
                    text_changed = response.changed();
                });

            if text_changed {
                save_last_text(&self.input_text);
            }

            ui.add_space(8.0);

            self.render_controls_row(ui, ctx);

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);

            self.render_history_section(ui, ctx);
        });
    }

    fn render_controls_row(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let same_as_last = self.is_same_as_last_synthesized();

        ui.horizontal_wrapped(|ui| {
            let speak_enabled =
                !self.is_synthesizing && !self.input_text.trim().is_empty() && !same_as_last;
            let speak_label = if self.is_synthesizing {
                "Озвучивание..."
            } else if same_as_last {
                "Уже озвучено"
            } else {
                "Озвучить"
            };
            let speak_button =
                egui::Button::new(egui::RichText::new(speak_label).strong())
                    .min_size(egui::vec2(130.0, 32.0));

            let speak_response = ui
                .add_enabled(speak_enabled, speak_button)
                .on_disabled_hover_text("Измените текст или выберите другой голос для новой озвучки");
            if speak_response.clicked() {
                self.start_synthesis(ctx);
            }

            ui.add_space(6.0);
            ui.label("Формат:");
            egui::ComboBox::from_id_salt("export_format_combo")
                .selected_text(self.export_format.label())
                .width(78.0)
                .show_ui(ui, |ui| {
                    for format in AudioFormat::ALL {
                        ui.selectable_value(&mut self.export_format, format, format.label());
                    }
                });

            let has_last_audio = self.last_audio.is_some();
            let save_label = if self.is_saving {
                "Сохранение...".to_string()
            } else {
                format!("Сохранить {}…", self.export_format.label())
            };
            if ui
                .add_enabled(
                    has_last_audio && !self.is_saving,
                    egui::Button::new(save_label).min_size(egui::vec2(132.0, 32.0)),
                )
                .clicked()
            {
                if let Some(bytes) = self.last_audio.clone() {
                    let voice_label = self.last_audio_voice.clone();
                    let format = self.export_format;
                    let speed = self.speed;
                    self.save_audio_dialog(ctx, bytes, voice_label, format, speed);
                }
            }
        });

        ui.add_space(6.0);

        ui.horizontal_wrapped(|ui| {
            ui.label("Громкость:");
            let volume_response = ui.add(
                egui::Slider::new(&mut self.volume, 0.0..=1.5)
                    .fixed_decimals(2)
                    .show_value(true),
            );
            if volume_response.changed() {
                if let Some(player) = &self.audio_player {
                    player.set_volume(self.volume);
                }
            }

            ui.add_space(12.0);
            ui.label("Скорость:");
            let speed_response = ui.add(
                egui::Slider::new(&mut self.speed, 0.5..=2.0)
                    .fixed_decimals(2)
                    .suffix("x")
                    .show_value(true),
            );
            if speed_response.changed() {
                if let Some(player) = &self.audio_player {
                    player.set_speed(self.speed);
                }
            }

            if ui.small_button("1.0x").clicked() {
                self.speed = 1.0;
                if let Some(player) = &self.audio_player {
                    player.set_speed(1.0);
                }
            }
        });
    }

    fn render_history_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("История сессии").strong().size(14.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !self.history.is_empty() && ui.small_button("Очистить историю").clicked() {
                    self.history.clear();
                }
            });
        });
        ui.add_space(4.0);

        if self.history.is_empty() {
            ui.weak("Озвученные фразы появятся здесь — их можно переслушать или сохранить в файл.");
            return;
        }

        let mut play_request: Option<(Vec<u8>, String)> = None;
        let mut save_request: Option<(Vec<u8>, String)> = None;
        let mut load_text_request: Option<(String, String)> = None;

        egui::ScrollArea::vertical()
            .id_salt("history_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for entry in &self.history {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.strong(&entry.voice_name);
                            ui.weak(&entry.timestamp);

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button(self.export_format.label()).clicked() {
                                        save_request = Some((
                                            entry.audio_bytes.clone(),
                                            entry.voice_name.clone(),
                                        ));
                                    }
                                    if ui.small_button("В текст").clicked() {
                                        load_text_request =
                                            Some((entry.text.clone(), entry.voice_key.clone()));
                                    }
                                    if ui.small_button("Слушать").clicked() {
                                        play_request = Some((
                                            entry.audio_bytes.clone(),
                                            entry.voice_name.clone(),
                                        ));
                                    }
                                },
                            );
                        });

                        let preview = truncate_preview(&entry.text, 140);
                        ui.label(preview);
                    });
                    ui.add_space(4.0);
                }
            });

        if let Some((bytes, voice_name)) = play_request {
            self.play_audio_bytes(bytes, &voice_name);
        }
        if let Some((bytes, voice_name)) = save_request {
            let format = self.export_format;
            let speed = self.speed;
            self.save_audio_dialog(ctx, bytes, voice_name, format, speed);
        }
        if let Some((text, voice_key)) = load_text_request {
            self.input_text = text;
            self.selected_voice_key = voice_key;
            save_last_text(&self.input_text);
        }
    }

    fn render_huggingface_window(&mut self, ctx: &egui::Context) {
        if !self.show_hf_window {
            return;
        }

        let mut is_open = self.show_hf_window;
        let installed_ids: HashSet<String> = list_installed_models()
            .into_iter()
            .map(|model| model.id)
            .collect();

        let mut download_request: Option<HfModelEntry> = None;
        let mut delete_request: Option<String> = None;
        let mut select_request: Option<(String, String)> = None;
        let mut inspect_repo_request: Option<String> = None;
        let mut search_repos_request = false;
        let mut reload_catalog_request = false;

        egui::Window::new("Модели Hugging Face (Piper TTS)")
            .open(&mut is_open)
            .default_size([720.0, 520.0])
            .min_size([560.0, 400.0])
            .resizable(true)
            .show(ctx, |ui| {
                let is_busy = self.hf_busy_message.is_some();

                // Статус окна
                ui.horizontal(|ui| {
                    if let Some(busy_msg) = &self.hf_busy_message {
                        ui.spinner();
                        ui.label(busy_msg);
                    } else {
                        let color = if self.hf_is_error {
                            egui::Color32::from_rgb(230, 95, 95)
                        } else {
                            ui.visuals().text_color()
                        };
                        ui.colored_label(color, &self.hf_status_message);
                    }
                });

                ui.separator();

                // Секция 1: Свой репозиторий или поиск на HF Hub
                ui.collapsing("Загрузить из произвольного репозитория или найти на Hugging Face Hub", |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Репозиторий:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.hf_custom_repo_input)
                                .hint_text("например: rhasspy/piper-voices или автор/модель")
                                .desired_width(290.0),
                        );
                        if ui
                            .add_enabled(!is_busy, egui::Button::new("Проверить файлы"))
                            .clicked()
                        {
                            inspect_repo_request = Some(self.hf_custom_repo_input.clone());
                        }
                    });

                    ui.add_space(4.0);

                    ui.horizontal(|ui| {
                        ui.label("Поиск Hub:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.hf_hub_search_query)
                                .hint_text("Запрос (например: piper russian)")
                                .desired_width(290.0),
                        );
                        if ui
                            .add_enabled(!is_busy, egui::Button::new("Искать на HF"))
                            .clicked()
                        {
                            search_repos_request = true;
                        }
                    });

                    if !self.hf_hub_repos.is_empty() {
                        ui.add_space(4.0);
                        ui.weak("Найденные репозитории (нажмите, чтобы посмотреть .onnx модели):");
                        egui::ScrollArea::vertical()
                            .id_salt("hf_hub_repos_scroll")
                            .max_height(90.0)
                            .show(ui, |ui| {
                                for repo in &self.hf_hub_repos {
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add_enabled(
                                                !is_busy,
                                                egui::Button::new(&repo.repo_id).small(),
                                            )
                                            .clicked()
                                        {
                                            self.hf_custom_repo_input = repo.repo_id.clone();
                                            inspect_repo_request = Some(repo.repo_id.clone());
                                        }
                                        ui.weak(format!(
                                            "↓ {} · ♥ {}",
                                            repo.downloads, repo.likes
                                        ));
                                    });
                                }
                            });
                    }

                    if !self.hf_custom_models.is_empty() {
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new("Найденные модели в репозитории:").strong());
                        for model in &self.hf_custom_models {
                            let is_installed = installed_ids.contains(&model.id);
                            let size_mb = model.size_bytes as f64 / (1024.0 * 1024.0);
                            ui.horizontal(|ui| {
                                ui.label(&model.name);
                                if model.size_bytes > 0 {
                                    ui.weak(format!("{size_mb:.1} МБ"));
                                }
                                if is_installed {
                                    if ui.small_button("Выбрать").clicked() {
                                        select_request =
                                            Some((model.id.clone(), model.name.clone()));
                                    }
                                    if ui.small_button("Удалить").clicked() {
                                        delete_request = Some(model.id.clone());
                                    }
                                } else if ui
                                    .add_enabled(!is_busy, egui::Button::new("Скачать").small())
                                    .clicked()
                                {
                                    download_request = Some(model.clone());
                                }
                            });
                        }
                    }
                });

                ui.add_space(6.0);

                // Секция 2: Каталог rhasspy/piper-voices
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Каталог Piper Voices").strong());
                    ui.add(
                        egui::TextEdit::singleline(&mut self.hf_search_query)
                            .hint_text("Поиск модели...")
                            .desired_width(180.0),
                    );

                    let hf_languages = self.available_hf_languages();
                    ui.label("Язык:");
                    egui::ComboBox::from_id_salt("hf_lang_filter")
                        .selected_text(&self.hf_language_filter)
                        .width(130.0)
                        .show_ui(ui, |ui| {
                            for language in hf_languages {
                                ui.selectable_value(
                                    &mut self.hf_language_filter,
                                    language.clone(),
                                    language,
                                );
                            }
                        });

                    if ui
                        .add_enabled(!is_busy, egui::Button::new("Обновить"))
                        .clicked()
                    {
                        reload_catalog_request = true;
                    }
                });

                ui.add_space(4.0);

                let query_lower = self.hf_search_query.trim().to_lowercase();
                let lang_filter = self.hf_language_filter.clone();

                let filtered_models: Vec<&HfModelEntry> = self
                    .hf_catalog
                    .iter()
                    .filter(|model| {
                        if lang_filter != "Все" && model.language_display != lang_filter {
                            return false;
                        }
                        if query_lower.is_empty() {
                            return true;
                        }
                        model.name.to_lowercase().contains(&query_lower)
                            || model.language_display.to_lowercase().contains(&query_lower)
                            || model.id.to_lowercase().contains(&query_lower)
                    })
                    .collect();

                ui.weak(format!(
                    "Моделей в списке: {} (установлено локально: {})",
                    filtered_models.len(),
                    installed_ids.len()
                ));
                ui.add_space(4.0);

                egui::ScrollArea::vertical()
                    .id_salt("hf_catalog_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for model in filtered_models {
                            let is_installed = installed_ids.contains(&model.id);
                            let size_mb = model.size_bytes as f64 / (1024.0 * 1024.0);

                            egui::Frame::group(ui.style()).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.strong(&model.name);
                                    ui.weak(format!(
                                        "{} · {:.1} МБ",
                                        model.language_display, size_mb
                                    ));

                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if is_installed {
                                                if ui.small_button("Удалить").clicked() {
                                                    delete_request = Some(model.id.clone());
                                                }
                                                if ui.small_button("Выбрать").clicked() {
                                                    select_request = Some((
                                                        model.id.clone(),
                                                        model.name.clone(),
                                                    ));
                                                }
                                                ui.colored_label(
                                                    egui::Color32::from_rgb(110, 195, 130),
                                                    "Скачана",
                                                );
                                            } else {
                                                let btn_label = if self.hf_downloading_id.as_deref()
                                                    == Some(&model.id)
                                                {
                                                    "Загрузка..."
                                                } else {
                                                    "Скачать"
                                                };
                                                if ui
                                                    .add_enabled(
                                                        !is_busy,
                                                        egui::Button::new(btn_label).small(),
                                                    )
                                                    .clicked()
                                                {
                                                    download_request = Some(model.clone());
                                                }
                                            }
                                        },
                                    );
                                });
                            });
                            ui.add_space(3.0);
                        }
                    });
            });

        self.show_hf_window = is_open;

        if reload_catalog_request {
            self.start_load_hf_catalog(ctx);
        }
        if search_repos_request {
            self.start_search_hf_repos(ctx);
        }
        if let Some(repo_id) = inspect_repo_request {
            self.start_inspect_hf_repo(ctx, repo_id);
        }
        if let Some(entry) = download_request {
            self.start_download_hf_model(ctx, entry);
        }
        if let Some((model_id, model_name)) = select_request {
            self.selected_voice_key = format!("huggingface:{model_id}");
            self.set_info(format!("Выбран локальный голос Hugging Face: {model_name}"));
        }
        if let Some(model_id) = delete_request {
            match delete_installed_model(&model_id) {
                Ok(()) => {
                    self.sync_huggingface_voices();
                    if self.selected_voice_key == format!("huggingface:{model_id}") {
                        self.selected_voice_key = "streamlabs:Maxim".to_string();
                    }
                    self.hf_status_message = "Модель удалена с диска.".to_string();
                    self.hf_is_error = false;
                }
                Err(error) => {
                    self.hf_status_message = error;
                    self.hf_is_error = true;
                }
            }
        }
    }
}

impl eframe::App for OpenSpeechApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker_events();
        self.poll_hf_events();
        self.poll_save_events();

        let ctrl_enter = ctx.input(|input| {
            (input.modifiers.ctrl || input.modifiers.command)
                && input.key_pressed(egui::Key::Enter)
        });
        if ctrl_enter {
            self.start_synthesis(ctx);
        }

        self.render_top_bar(ctx);
        self.render_status_bar(ctx);
        self.render_voices_sidebar(ctx);
        self.render_main_panel(ctx);
        self.render_huggingface_window(ctx);

        if self.is_synthesizing
            || self.is_refreshing_voices
            || self.is_saving
            || self.hf_busy_message.is_some()
        {
            ctx.request_repaint();
        }

        self.handle_screenshot_capture(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        save_last_text(&self.input_text);
        logger::info("Завершение работы OpenSpeech");
    }
}

impl OpenSpeechApp {
    fn handle_screenshot_capture(&mut self, ctx: &egui::Context) {
        let Some(target_path) = self.screenshot_path.clone() else {
            return;
        };

        self.frames_rendered += 1;
        if self.frames_rendered == 3 && !self.screenshot_requested {
            self.screenshot_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }

        let captured_image = ctx.input(|input| {
            input.raw.events.iter().find_map(|event| match event {
                egui::Event::Screenshot { image, .. } => Some(Arc::clone(image)),
                _ => None,
            })
        });

        if let Some(image) = captured_image {
            let [width, height] = image.size;
            let mut ppm_bytes = format!("P6\n{width} {height}\n255\n").into_bytes();
            ppm_bytes.reserve(width * height * 3);
            for pixel in &image.pixels {
                ppm_bytes.push(pixel.r());
                ppm_bytes.push(pixel.g());
                ppm_bytes.push(pixel.b());
            }
            let _ = fs::write(&target_path, ppm_bytes);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if self.frames_rendered < 10 {
            ctx.request_repaint();
        }
    }
}

enum IconKind {
    Play,
    Stop,
}

fn draw_icon_button(ui: &mut egui::Ui, enabled: bool, kind: IconKind) -> egui::Response {
    let button_size = egui::vec2(30.0, 28.0);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };

    let (rect, response) = ui.allocate_exact_size(button_size, sense);
    if ui.is_rect_visible(rect) {
        let visuals = if enabled {
            ui.style().interact(&response)
        } else {
            &ui.visuals().widgets.noninteractive
        };

        let bg_fill = if enabled && response.hovered() {
            visuals.bg_fill
        } else {
            ui.visuals().widgets.inactive.weak_bg_fill
        };

        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(6), bg_fill);

        if enabled && response.hovered() {
            ui.painter().rect_stroke(
                rect,
                egui::CornerRadius::same(6),
                visuals.bg_stroke,
                egui::StrokeKind::Inside,
            );
        }

        let icon_color = if enabled {
            visuals.fg_stroke.color
        } else {
            ui.visuals().weak_text_color()
        };

        let center = rect.center();
        match kind {
            IconKind::Play => {
                let half_h = 6.0;
                let left_x = center.x - 4.0;
                let right_x = center.x + 6.0;
                let points = vec![
                    egui::pos2(left_x, center.y - half_h),
                    egui::pos2(right_x, center.y),
                    egui::pos2(left_x, center.y + half_h),
                ];
                ui.painter()
                    .add(egui::Shape::convex_polygon(points, icon_color, egui::Stroke::NONE));
            }
            IconKind::Stop => {
                let stop_rect = egui::Rect::from_center_size(center, egui::vec2(10.0, 10.0));
                ui.painter()
                    .rect_filled(stop_rect, egui::CornerRadius::same(2), icon_color);
            }
        }
    }

    response
}

fn last_text_file_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Ok(app_data) = std::env::var("APPDATA") {
            let trimmed = app_data.trim();
            if !trimmed.is_empty() {
                let config_path = PathBuf::from(trimmed).join("openspeech").join("last_text.txt");
                return Some(config_path);
            }
        }

        let user_profile = std::env::var("USERPROFILE").ok()?;
        let trimmed_profile = user_profile.trim();
        if trimmed_profile.is_empty() {
            return None;
        }
        let fallback_path = PathBuf::from(trimmed_profile)
            .join("AppData")
            .join("Roaming")
            .join("openspeech")
            .join("last_text.txt");
        return Some(fallback_path);
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(xdg_config) = std::env::var("XDG_CONFIG_HOME") {
            let trimmed = xdg_config.trim();
            if !trimmed.is_empty() {
                let config_path = PathBuf::from(trimmed).join("openspeech").join("last_text.txt");
                return Some(config_path);
            }
        }

        let home = std::env::var("HOME").ok()?;
        let fallback_path = PathBuf::from(home)
            .join(".config")
            .join("openspeech")
            .join("last_text.txt");
        Some(fallback_path)
    }
}

fn load_saved_text() -> String {
    let default_text = "Привет! Это проверка озвучки голосом Бот Максим.".to_string();
    let Some(path) = last_text_file_path() else {
        return default_text;
    };

    match fs::read_to_string(path) {
        Ok(saved) => saved,
        Err(_) => default_text,
    }
}

fn save_last_text(text: &str) {
    let Some(path) = last_text_file_path() else {
        return;
    };

    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, text);
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
    let single_line = text.replace('\n', " ");
    let char_count = single_line.chars().count();
    if char_count <= max_chars {
        return single_line;
    }

    let truncated: String = single_line.chars().take(max_chars).collect();
    format!("{truncated}…")
}

fn cyrillic_font_candidate_paths() -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let windows_dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());
        let fonts_dir = PathBuf::from(windows_dir).join("Fonts");
        return vec![
            fonts_dir.join("segoeui.ttf"),
            fonts_dir.join("arial.ttf"),
            fonts_dir.join("tahoma.ttf"),
            fonts_dir.join("DejaVuSans.ttf"),
        ];
    }

    #[cfg(not(target_os = "windows"))]
    {
        vec![
            PathBuf::from("/usr/share/fonts/noto/NotoSans-Regular.ttf"),
            PathBuf::from("/usr/share/fonts/TTF/DejaVuSans.ttf"),
        ]
    }
}

fn configure_cyrillic_fonts(ctx: &egui::Context) {
    let candidate_paths = cyrillic_font_candidate_paths();

    for path in candidate_paths {
        if !path.exists() {
            continue;
        }
        if let Ok(font_bytes) = fs::read(&path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "system_cyrillic".to_string(),
                Arc::new(egui::FontData::from_owned(font_bytes)),
            );
            if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                family.insert(0, "system_cyrillic".to_string());
            }
            if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
                family.push("system_cyrillic".to_string());
            }
            ctx.set_fonts(fonts);
            break;
        }
    }
}

fn apply_theme(ctx: &egui::Context, dark: bool) {
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    visuals.window_corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(6);

    ctx.set_visuals(visuals);
}

fn ensure_file_extension(path: PathBuf, expected_extension: &str) -> PathBuf {
    if path.extension().is_some() {
        return path;
    }
    let mut updated = path;
    updated.set_extension(expected_extension);
    updated
}

fn write_audio_file_verified(path: &Path, bytes: &[u8]) -> Result<u64, String> {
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

fn log_startup_diagnostics() {
    let version = env!("CARGO_PKG_VERSION");
    let os_name = std::env::consts::OS;
    let arch_name = std::env::consts::ARCH;
    let exe_path = std::env::current_exe()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|error| format!("не удалось определить ({error})"));
    let log_path = logger::log_file_path()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "не определено".to_string());
    let data_dir = huggingface::openspeech_data_dir()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "не определено".to_string());
    let config_path = last_text_file_path()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "не определено".to_string());
    let ffmpeg_status = check_ffmpeg_availability();

    logger::info(format!(
        "=== Запуск {APP_NAME} v{version} ({os_name}/{arch_name}) ==="
    ));
    logger::info(format!("Исполняемый файл: {exe_path}"));
    logger::info(format!("Файл лога: {log_path}"));
    logger::info(format!("Папка данных: {data_dir}"));
    logger::info(format!("Файл последнего текста: {config_path}"));
    logger::info(format!("ffmpeg: {ffmpeg_status}"));
}

fn main() -> eframe::Result {
    let _ = logger::init();
    logger::install_panic_hook();
    log_startup_diagnostics();

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_NAME)
            .with_inner_size([1020.0, 680.0])
            .with_min_inner_size([780.0, 520.0]),
        ..Default::default()
    };

    eframe::run_native(
        APP_NAME,
        native_options,
        Box::new(|creation_context| Ok(Box::new(OpenSpeechApp::new(creation_context)))),
    )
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
