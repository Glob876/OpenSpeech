use std::fs;
use std::io::{self, IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use openspeech::audio::{
    AudioFormat, AudioPlayer, check_ffmpeg_availability, convert_audio_to_format,
    describe_audio_bytes, is_default_speed,
};
use openspeech::espeak::find_existing_espeak_runtime;
use openspeech::huggingface::{
    HfModelEntry, delete_installed_model, download_hf_model, fetch_piper_voices_catalog,
    find_piper_binary, inspect_hf_repo_models, list_installed_models, openspeech_data_dir,
    search_hf_tts_repos,
};
use openspeech::logger;
use openspeech::tts::{
    TtsProvider, VoiceInfo, fetch_online_voices, load_default_voices, synthesize_speech,
};
use openspeech::{ensure_file_extension, write_audio_file_verified};

const DEFAULT_VOICE_KEY: &str = "streamlabs:Maxim";
const DEFAULT_MODELS_LIMIT: usize = 30;
const MIN_SPEED: f32 = 0.5;
const MAX_SPEED: f32 = 2.0;
const MIN_VOLUME: f32 = 0.0;
const MAX_VOLUME: f32 = 1.5;

#[derive(Debug, PartialEq)]
enum CliCommand {
    Help(HelpTopic),
    Version,
    Speak(SpeakOptions),
    Voices(VoicesOptions),
    Models(ModelsCommand),
    Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HelpTopic {
    Root,
    Speak,
    Voices,
    Models,
    Status,
}

#[derive(Debug, PartialEq)]
struct SpeakOptions {
    text_parts: Vec<String>,
    file_path: Option<PathBuf>,
    read_stdin: bool,
    voice_query: String,
    output_path: Option<PathBuf>,
    format: Option<AudioFormat>,
    speed: f32,
    volume: f32,
    play_mode: PlayMode,
    online_voices: bool,
    quiet: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlayMode {
    Auto,
    Always,
    Never,
}

#[derive(Debug, PartialEq, Eq)]
struct VoicesOptions {
    online: bool,
    provider: Option<TtsProvider>,
    lang_filter: Option<String>,
    search_query: Option<String>,
    json: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum ModelsCommand {
    List {
        json: bool,
    },
    Catalog {
        lang_filter: Option<String>,
        search_query: Option<String>,
        limit: usize,
        json: bool,
    },
    Search {
        query: String,
        limit: usize,
        json: bool,
    },
    Inspect {
        repo_id: String,
        json: bool,
    },
    Download {
        model_query: String,
        repo_id: Option<String>,
    },
    Delete {
        model_id: String,
    },
}

fn main() -> ExitCode {
    let _ = logger::init();
    logger::install_panic_hook();

    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let command = match parse_cli_args(&raw_args) {
        Ok(parsed) => parsed,
        Err(error_message) => {
            eprintln!("Ошибка: {error_message}");
            eprintln!("Используйте `openspeech-cli --help` для справки.");
            return ExitCode::from(2);
        }
    };

    let execution_result = match command {
        CliCommand::Help(topic) => {
            print_help(topic);
            Ok(())
        }
        CliCommand::Version => {
            println!("openspeech-cli {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        CliCommand::Speak(options) => run_speak_command(options),
        CliCommand::Voices(options) => run_voices_command(options),
        CliCommand::Models(subcommand) => run_models_command(subcommand),
        CliCommand::Status => {
            run_status_command();
            Ok(())
        }
    };

    match execution_result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error_message) => {
            logger::error(format!("CLI ошибка: {error_message}"));
            eprintln!("Ошибка: {error_message}");
            ExitCode::FAILURE
        }
    }
}

fn parse_cli_args(args: &[String]) -> Result<CliCommand, String> {
    let Some(first_arg) = args.first() else {
        return Ok(CliCommand::Help(HelpTopic::Root));
    };

    match first_arg.as_str() {
        "-h" | "--help" | "help" => {
            let topic = match args.get(1).map(String::as_str) {
                Some("speak") => HelpTopic::Speak,
                Some("voices") => HelpTopic::Voices,
                Some("models") => HelpTopic::Models,
                Some("status") | Some("info") => HelpTopic::Status,
                None => HelpTopic::Root,
                Some(unknown) => {
                    return Err(format!("неизвестный раздел справки: {unknown}"));
                }
            };
            Ok(CliCommand::Help(topic))
        }
        "-V" | "--version" | "version" => Ok(CliCommand::Version),
        "speak" => parse_speak_args(&args[1..]),
        "voices" => parse_voices_args(&args[1..]),
        "models" => parse_models_args(&args[1..]),
        "status" | "info" => parse_status_args(&args[1..]),
        _ => parse_speak_args(args),
    }
}

fn parse_status_args(args: &[String]) -> Result<CliCommand, String> {
    if let Some(first_arg) = args.first() {
        if first_arg == "-h" || first_arg == "--help" {
            return Ok(CliCommand::Help(HelpTopic::Status));
        }
        return Err(format!("неизвестный аргумент для status: {first_arg}"));
    }
    Ok(CliCommand::Status)
}

fn parse_speak_args(args: &[String]) -> Result<CliCommand, String> {
    let mut text_parts: Vec<String> = Vec::new();
    let mut file_path: Option<PathBuf> = None;
    let mut read_stdin = false;
    let mut voice_query = DEFAULT_VOICE_KEY.to_string();
    let mut output_path: Option<PathBuf> = None;
    let mut format: Option<AudioFormat> = None;
    let mut speed: f32 = 1.0;
    let mut volume: f32 = 1.0;
    let mut play_mode = PlayMode::Auto;
    let mut online_voices = false;
    let mut quiet = false;
    let mut only_positional = false;

    let mut index = 0;
    while index < args.len() {
        let current = &args[index];

        if only_positional {
            text_parts.push(current.clone());
            index += 1;
            continue;
        }

        match current.as_str() {
            "--" => {
                only_positional = true;
            }
            "-h" | "--help" => {
                return Ok(CliCommand::Help(HelpTopic::Speak));
            }
            "-f" | "--file" => {
                let value = take_option_value(args, &mut index, current)?;
                if value == "-" {
                    read_stdin = true;
                } else {
                    file_path = Some(PathBuf::from(value));
                }
            }
            "--stdin" => {
                read_stdin = true;
            }
            "-v" | "--voice" => {
                let value = take_option_value(args, &mut index, current)?;
                voice_query = value.to_string();
            }
            "-o" | "--output" => {
                let value = take_option_value(args, &mut index, current)?;
                output_path = Some(PathBuf::from(value));
            }
            "-F" | "--format" => {
                let value = take_option_value(args, &mut index, current)?;
                let parsed_format = AudioFormat::from_name(value).ok_or_else(|| {
                    format!("неизвестный формат '{value}' (доступны: mp3, wav, ogg, opus)")
                })?;
                format = Some(parsed_format);
            }
            "-s" | "--speed" => {
                let value = take_option_value(args, &mut index, current)?;
                let parsed_speed = parse_bounded_f32(value, "скорость", MIN_SPEED, MAX_SPEED)?;
                speed = parsed_speed;
            }
            "--volume" => {
                let value = take_option_value(args, &mut index, current)?;
                let parsed_volume = parse_bounded_f32(value, "громкость", MIN_VOLUME, MAX_VOLUME)?;
                volume = parsed_volume;
            }
            "--play" => {
                play_mode = PlayMode::Always;
            }
            "--no-play" => {
                play_mode = PlayMode::Never;
            }
            "--online" => {
                online_voices = true;
            }
            "-q" | "--quiet" => {
                quiet = true;
            }
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("неизвестный флаг: {other}"));
            }
            other => {
                text_parts.push(other.to_string());
            }
        }

        index += 1;
    }

    let source_count = usize::from(!text_parts.is_empty())
        + usize::from(file_path.is_some())
        + usize::from(read_stdin);
    if source_count > 1 {
        return Err(
            "укажите только один источник текста: аргумент, --file или --stdin".to_string(),
        );
    }

    Ok(CliCommand::Speak(SpeakOptions {
        text_parts,
        file_path,
        read_stdin,
        voice_query,
        output_path,
        format,
        speed,
        volume,
        play_mode,
        online_voices,
        quiet,
    }))
}

fn parse_voices_args(args: &[String]) -> Result<CliCommand, String> {
    let mut online = false;
    let mut provider: Option<TtsProvider> = None;
    let mut lang_filter: Option<String> = None;
    let mut search_query: Option<String> = None;
    let mut json = false;

    let mut index = 0;
    while index < args.len() {
        let current = &args[index];
        match current.as_str() {
            "-h" | "--help" => {
                return Ok(CliCommand::Help(HelpTopic::Voices));
            }
            "--online" => {
                online = true;
            }
            "-p" | "--provider" => {
                let value = take_option_value(args, &mut index, current)?;
                let parsed_provider = TtsProvider::from_id(value).ok_or_else(|| {
                    let available_ids: Vec<&str> =
                        TtsProvider::ALL.iter().map(|item| item.id()).collect();
                    format!(
                        "неизвестный провайдер '{value}' (доступны: {})",
                        available_ids.join(", ")
                    )
                })?;
                provider = Some(parsed_provider);
            }
            "-l" | "--lang" => {
                let value = take_option_value(args, &mut index, current)?;
                lang_filter = Some(value.to_string());
            }
            "-s" | "--search" => {
                let value = take_option_value(args, &mut index, current)?;
                search_query = Some(value.to_string());
            }
            "--json" => {
                json = true;
            }
            other => {
                return Err(format!("неизвестный аргумент для voices: {other}"));
            }
        }
        index += 1;
    }

    Ok(CliCommand::Voices(VoicesOptions {
        online,
        provider,
        lang_filter,
        search_query,
        json,
    }))
}

fn parse_models_args(args: &[String]) -> Result<CliCommand, String> {
    let Some(subcommand) = args.first().map(String::as_str) else {
        return Ok(CliCommand::Models(ModelsCommand::List { json: false }));
    };

    match subcommand {
        "-h" | "--help" => Ok(CliCommand::Help(HelpTopic::Models)),
        "--json" if args.len() == 1 => Ok(CliCommand::Models(ModelsCommand::List { json: true })),
        "list" => {
            let mut json = false;
            for arg in &args[1..] {
                match arg.as_str() {
                    "-h" | "--help" => return Ok(CliCommand::Help(HelpTopic::Models)),
                    "--json" => json = true,
                    other => return Err(format!("неизвестный аргумент для models list: {other}")),
                }
            }
            Ok(CliCommand::Models(ModelsCommand::List { json }))
        }
        "catalog" => {
            let mut lang_filter: Option<String> = None;
            let mut search_query: Option<String> = None;
            let mut limit = DEFAULT_MODELS_LIMIT;
            let mut json = false;

            let mut index = 1;
            while index < args.len() {
                let current = &args[index];
                match current.as_str() {
                    "-h" | "--help" => return Ok(CliCommand::Help(HelpTopic::Models)),
                    "-l" | "--lang" => {
                        lang_filter =
                            Some(take_option_value(args, &mut index, current)?.to_string());
                    }
                    "-s" | "--search" => {
                        search_query =
                            Some(take_option_value(args, &mut index, current)?.to_string());
                    }
                    "--limit" => {
                        let raw_limit = take_option_value(args, &mut index, current)?;
                        limit = parse_positive_usize(raw_limit, "limit")?;
                    }
                    "--json" => {
                        json = true;
                    }
                    other => {
                        return Err(format!("неизвестный аргумент для models catalog: {other}"));
                    }
                }
                index += 1;
            }

            Ok(CliCommand::Models(ModelsCommand::Catalog {
                lang_filter,
                search_query,
                limit,
                json,
            }))
        }
        "search" => {
            let mut query_parts: Vec<String> = Vec::new();
            let mut limit = DEFAULT_MODELS_LIMIT;
            let mut json = false;

            let mut index = 1;
            while index < args.len() {
                let current = &args[index];
                match current.as_str() {
                    "-h" | "--help" => return Ok(CliCommand::Help(HelpTopic::Models)),
                    "--limit" => {
                        let raw_limit = take_option_value(args, &mut index, current)?;
                        limit = parse_positive_usize(raw_limit, "limit")?;
                    }
                    "--json" => {
                        json = true;
                    }
                    other if other.starts_with('-') => {
                        return Err(format!("неизвестный флаг для models search: {other}"));
                    }
                    other => {
                        query_parts.push(other.to_string());
                    }
                }
                index += 1;
            }

            let query = query_parts.join(" ").trim().to_string();
            if query.is_empty() {
                return Err("укажите поисковый запрос для `models search`".to_string());
            }

            Ok(CliCommand::Models(ModelsCommand::Search {
                query,
                limit,
                json,
            }))
        }
        "inspect" => {
            let mut repo_id: Option<String> = None;
            let mut json = false;

            for arg in &args[1..] {
                match arg.as_str() {
                    "-h" | "--help" => return Ok(CliCommand::Help(HelpTopic::Models)),
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("неизвестный флаг для models inspect: {other}"));
                    }
                    other => {
                        if repo_id.is_some() {
                            return Err(
                                "укажите только один репозиторий для `models inspect`".to_string()
                            );
                        }
                        repo_id = Some(other.to_string());
                    }
                }
            }

            let target_repo = repo_id.ok_or_else(|| {
                "укажите репозиторий вида author/repo для `models inspect`".to_string()
            })?;
            Ok(CliCommand::Models(ModelsCommand::Inspect {
                repo_id: target_repo,
                json,
            }))
        }
        "download" => {
            let mut model_query: Option<String> = None;
            let mut repo_id: Option<String> = None;

            let mut index = 1;
            while index < args.len() {
                let current = &args[index];
                match current.as_str() {
                    "-h" | "--help" => return Ok(CliCommand::Help(HelpTopic::Models)),
                    "--repo" => {
                        repo_id = Some(take_option_value(args, &mut index, current)?.to_string());
                    }
                    other if other.starts_with('-') => {
                        return Err(format!("неизвестный флаг для models download: {other}"));
                    }
                    other => {
                        if model_query.is_some() {
                            return Err(
                                "укажите только одну модель для `models download`".to_string()
                            );
                        }
                        model_query = Some(other.to_string());
                    }
                }
                index += 1;
            }

            let target_query = model_query
                .ok_or_else(|| "укажите ID или имя модели для `models download`".to_string())?;
            Ok(CliCommand::Models(ModelsCommand::Download {
                model_query: target_query,
                repo_id,
            }))
        }
        "delete" | "remove" | "rm" => {
            let Some(model_id) = args.get(1) else {
                return Err("укажите ID установленной модели для `models delete`".to_string());
            };
            if model_id == "-h" || model_id == "--help" {
                return Ok(CliCommand::Help(HelpTopic::Models));
            }
            if args.len() > 2 {
                return Err("укажите только один ID модели для `models delete`".to_string());
            }
            Ok(CliCommand::Models(ModelsCommand::Delete {
                model_id: model_id.clone(),
            }))
        }
        other => Err(format!("неизвестная подкоманда models: {other}")),
    }
}

fn take_option_value<'a>(
    args: &'a [String],
    index: &mut usize,
    flag_name: &str,
) -> Result<&'a str, String> {
    let next_index = *index + 1;
    let value = args
        .get(next_index)
        .ok_or_else(|| format!("для флага {flag_name} требуется значение"))?;
    *index = next_index;
    Ok(value.as_str())
}

fn parse_bounded_f32(raw: &str, label: &str, min_val: f32, max_val: f32) -> Result<f32, String> {
    let parsed: f32 = raw
        .trim()
        .parse()
        .map_err(|_| format!("некорректное числовое значение для '{label}': {raw}"))?;
    if !parsed.is_finite() || parsed < min_val || parsed > max_val {
        return Err(format!(
            "значение для '{label}' должно быть в диапазоне {min_val:.1}..={max_val:.1}, получено: {raw}"
        ));
    }
    Ok(parsed)
}

fn parse_positive_usize(raw: &str, label: &str) -> Result<usize, String> {
    let parsed: usize = raw
        .trim()
        .parse()
        .map_err(|_| format!("ожидалось целое положительное число для '{label}': {raw}"))?;
    if parsed == 0 {
        return Err(format!("значение для '{label}' должно быть больше нуля"));
    }
    Ok(parsed)
}

fn run_speak_command(options: SpeakOptions) -> Result<(), String> {
    let input_text = read_input_text(&options)?;
    let trimmed_text = input_text.trim();
    if trimmed_text.is_empty() {
        return Err("текст для озвучки пуст".to_string());
    }

    let should_play = match options.play_mode {
        PlayMode::Auto => options.output_path.is_none(),
        PlayMode::Always => true,
        PlayMode::Never => false,
    };

    if options.output_path.is_none() && !should_play {
        return Err("не указан --output и отключено воспроизведение (--no-play)".to_string());
    }

    let voices = if options.online_voices {
        if !options.quiet {
            eprintln!("Загрузка полного списка голосов из онлайн-API...");
        }
        fetch_online_voices()?
    } else {
        load_default_voices()
    };

    let voice = resolve_voice(&voices, &options.voice_query).ok_or_else(|| {
        if options.online_voices {
            format!(
                "голос '{}' не найден. Проверьте список через `openspeech-cli voices --online`",
                options.voice_query
            )
        } else {
            format!(
                "голос '{}' не найден во встроенном списке. Попробуйте добавить `--online` или проверить `openspeech-cli voices`",
                options.voice_query
            )
        }
    })?;

    let voice_key = voice.unique_key();
    let voice_title = voice.display_title();
    logger::info(format!(
        "CLI синтез: provider={}, voice={voice_key}, chars={}, bytes={}",
        voice.provider.id(),
        trimmed_text.chars().count(),
        trimmed_text.len()
    ));

    if !options.quiet {
        eprintln!("Синтез: {voice_title} [{voice_key}]...");
    }

    let quiet = options.quiet;
    let audio_bytes = synthesize_speech(voice, trimmed_text, |current, total| {
        if !quiet && total > 1 {
            eprintln!("  часть {current} из {total}...");
        }
    })?;

    logger::info(format!(
        "CLI синтез завершён: voice={voice_key}, аудио={}",
        describe_audio_bytes(&audio_bytes)
    ));

    if let Some(raw_output_path) = options.output_path {
        let target_format = resolve_output_format(&raw_output_path, options.format);
        let final_path = ensure_file_extension(raw_output_path, target_format.extension());

        if !options.quiet {
            if is_default_speed(options.speed) {
                eprintln!(
                    "Сохранение в {} ({})...",
                    final_path.display(),
                    target_format.label()
                );
            } else {
                eprintln!(
                    "Сохранение в {} ({}, скорость {:.2}x)...",
                    final_path.display(),
                    target_format.label(),
                    options.speed
                );
            }
        }

        let converted_bytes = convert_audio_to_format(&audio_bytes, target_format, options.speed)?;
        let written_size = write_audio_file_verified(&final_path, &converted_bytes)?;
        println!("{}", final_path.display());

        if !options.quiet {
            eprintln!("Сохранено: {} ({written_size} Б)", final_path.display());
        }
    }

    if should_play {
        let mut player = AudioPlayer::try_new()?;
        if !options.quiet {
            eprintln!(
                "Воспроизведение (громкость {:.2}, скорость {:.2}x)...",
                options.volume, options.speed
            );
        }
        player.play(audio_bytes, options.volume, options.speed)?;
        player.wait_until_end();
    }

    Ok(())
}

fn read_input_text(options: &SpeakOptions) -> Result<String, String> {
    if !options.text_parts.is_empty() {
        return Ok(options.text_parts.join(" "));
    }

    if let Some(path) = &options.file_path {
        let content = fs::read_to_string(path)
            .map_err(|error| format!("не удалось прочитать файл '{}': {error}", path.display()))?;
        return Ok(content);
    }

    let should_read_stdin = options.read_stdin || !io::stdin().is_terminal();
    if should_read_stdin {
        let mut buffer = String::new();
        io::stdin()
            .read_to_string(&mut buffer)
            .map_err(|error| format!("не удалось прочитать текст из stdin: {error}"))?;
        return Ok(buffer);
    }

    Err(
        "не передан текст для озвучки (укажите аргумент, --file <путь> или передайте текст через stdin)"
            .to_string(),
    )
}

fn resolve_output_format(output_path: &Path, explicit_format: Option<AudioFormat>) -> AudioFormat {
    if let Some(format) = explicit_format {
        return format;
    }

    if let Some(extension) = output_path.extension().and_then(|value| value.to_str())
        && let Some(detected_format) = AudioFormat::from_name(extension)
    {
        return detected_format;
    }

    AudioFormat::Opus
}

fn resolve_voice<'a>(voices: &'a [VoiceInfo], query: &str) -> Option<&'a VoiceInfo> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lowered = trimmed.to_ascii_lowercase();

    if let Some(exact_key) = voices
        .iter()
        .find(|voice| voice.unique_key().to_ascii_lowercase() == lowered)
    {
        return Some(exact_key);
    }

    if let Some(streamlabs_vid) = voices.iter().find(|voice| {
        voice.provider == TtsProvider::Streamlabs && voice.vid.to_ascii_lowercase() == lowered
    }) {
        return Some(streamlabs_vid);
    }

    if let Some(exact_vid) = voices
        .iter()
        .find(|voice| voice.vid.to_ascii_lowercase() == lowered)
    {
        return Some(exact_vid);
    }

    voices
        .iter()
        .find(|voice| voice.name.to_ascii_lowercase() == lowered)
}

fn run_voices_command(options: VoicesOptions) -> Result<(), String> {
    let mut voices = if options.online {
        fetch_online_voices()?
    } else {
        load_default_voices()
    };

    if let Some(provider_filter) = options.provider {
        voices.retain(|voice| voice.provider == provider_filter);
    }

    if let Some(lang_filter) = &options.lang_filter {
        let needle = lang_filter.trim().to_lowercase();
        voices.retain(|voice| {
            voice.lang.to_lowercase().contains(&needle)
                || voice.language_display().to_lowercase().contains(&needle)
                || voice.flag.to_lowercase().contains(&needle)
                || voice.accent.to_lowercase().contains(&needle)
        });
    }

    if let Some(search_query) = &options.search_query {
        let needle = search_query.trim().to_lowercase();
        voices.retain(|voice| {
            voice.name.to_lowercase().contains(&needle)
                || voice.vid.to_lowercase().contains(&needle)
                || voice.unique_key().to_lowercase().contains(&needle)
                || voice.display_title().to_lowercase().contains(&needle)
        });
    }

    if options.json {
        let serialized = serde_json::to_string_pretty(&voices)
            .map_err(|error| format!("не удалось сформировать JSON: {error}"))?;
        println!("{serialized}");
        return Ok(());
    }

    if voices.is_empty() {
        println!("Подходящие голоса не найдены.");
        return Ok(());
    }

    for voice in &voices {
        println!(
            "{:<36}  {:<28}  {}",
            voice.unique_key(),
            voice.display_title(),
            voice.subtitle()
        );
    }
    eprintln!("Всего: {}", voices.len());
    Ok(())
}

fn run_models_command(command: ModelsCommand) -> Result<(), String> {
    match command {
        ModelsCommand::List { json } => {
            let installed = list_installed_models();
            if json {
                let serialized = serde_json::to_string_pretty(&installed)
                    .map_err(|error| format!("не удалось сформировать JSON: {error}"))?;
                println!("{serialized}");
                return Ok(());
            }

            if installed.is_empty() {
                println!("Установленные модели Hugging Face отсутствуют.");
                return Ok(());
            }

            for model in &installed {
                println!(
                    "{:<36}  {:<22}  {} ({})",
                    model.id, model.name, model.language_display, model.quality
                );
            }
            eprintln!("Установлено: {}", installed.len());
            Ok(())
        }
        ModelsCommand::Catalog {
            lang_filter,
            search_query,
            limit,
            json,
        } => {
            eprintln!("Загрузка каталога rhasspy/piper-voices...");
            let mut entries = fetch_piper_voices_catalog()?;
            filter_hf_entries(
                &mut entries,
                lang_filter.as_deref(),
                search_query.as_deref(),
            );
            let total_matched = entries.len();
            entries.truncate(limit);
            print_hf_entries(&entries, total_matched, json)
        }
        ModelsCommand::Search { query, limit, json } => {
            eprintln!("Поиск репозиториев Hugging Face: '{query}'...");
            let mut repos = search_hf_tts_repos(&query)?;
            let total_matched = repos.len();
            repos.truncate(limit);

            if json {
                let serialized = serde_json::to_string_pretty(&repos)
                    .map_err(|error| format!("не удалось сформировать JSON: {error}"))?;
                println!("{serialized}");
                return Ok(());
            }

            if repos.is_empty() {
                println!("Репозитории не найдены.");
                return Ok(());
            }

            for repo in &repos {
                println!(
                    "{:<42}  скачиваний: {:<8}  лайков: {}",
                    repo.repo_id, repo.downloads, repo.likes
                );
            }
            if total_matched > repos.len() {
                eprintln!("Показано {} из {total_matched}.", repos.len());
            }
            Ok(())
        }
        ModelsCommand::Inspect { repo_id, json } => {
            eprintln!("Проверка репозитория {repo_id}...");
            let entries = inspect_hf_repo_models(&repo_id)?;
            let total_matched = entries.len();
            print_hf_entries(&entries, total_matched, json)
        }
        ModelsCommand::Download {
            model_query,
            repo_id,
        } => {
            let entries = match &repo_id {
                Some(target_repo) => {
                    eprintln!("Загрузка списка моделей из {target_repo}...");
                    inspect_hf_repo_models(target_repo)?
                }
                None => {
                    eprintln!("Загрузка каталога rhasspy/piper-voices...");
                    fetch_piper_voices_catalog()?
                }
            };

            let lowered_query = model_query.trim().to_ascii_lowercase();
            let target_entry = entries
                .iter()
                .find(|entry| entry.id.to_ascii_lowercase() == lowered_query)
                .or_else(|| {
                    entries
                        .iter()
                        .find(|entry| entry.name.to_ascii_lowercase() == lowered_query)
                })
                .ok_or_else(|| format!("модель '{model_query}' не найдена"))?;

            let installed = download_hf_model(target_entry, |status_message| {
                eprintln!("{status_message}");
            })?;
            println!("huggingface:{}", installed.id);
            eprintln!(
                "Модель '{}' скачана. Используйте `-v huggingface:{}`.",
                installed.name, installed.id
            );
            Ok(())
        }
        ModelsCommand::Delete { model_id } => {
            delete_installed_model(&model_id)?;
            eprintln!("Модель '{model_id}' удалена.");
            Ok(())
        }
    }
}

fn filter_hf_entries(
    entries: &mut Vec<HfModelEntry>,
    lang_filter: Option<&str>,
    search_query: Option<&str>,
) {
    if let Some(language) = lang_filter {
        let needle = language.trim().to_lowercase();
        entries.retain(|entry| {
            entry.language_code.to_lowercase().contains(&needle)
                || entry.language_display.to_lowercase().contains(&needle)
        });
    }

    if let Some(query) = search_query {
        let needle = query.trim().to_lowercase();
        entries.retain(|entry| {
            entry.id.to_lowercase().contains(&needle)
                || entry.name.to_lowercase().contains(&needle)
                || entry.repo_id.to_lowercase().contains(&needle)
        });
    }
}

fn print_hf_entries(
    entries: &[HfModelEntry],
    total_matched: usize,
    json: bool,
) -> Result<(), String> {
    if json {
        let serialized = serde_json::to_string_pretty(entries)
            .map_err(|error| format!("не удалось сформировать JSON: {error}"))?;
        println!("{serialized}");
        return Ok(());
    }

    if entries.is_empty() {
        println!("Подходящие модели не найдены.");
        return Ok(());
    }

    for entry in entries {
        let size_mb = (entry.size_bytes as f64) / (1024.0 * 1024.0);
        println!(
            "{:<38}  {:<18}  {:<10}  {:>6.1} МБ",
            entry.id, entry.language_display, entry.quality, size_mb
        );
    }

    if total_matched > entries.len() {
        eprintln!(
            "Показано {} из {total_matched} (используйте --limit или фильтры).",
            entries.len()
        );
    } else {
        eprintln!("Всего: {total_matched}");
    }
    Ok(())
}

fn run_status_command() {
    let data_dir = openspeech_data_dir()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "не определена".to_string());
    let log_path = logger::log_file_path()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "не определён".to_string());
    let piper_status = find_piper_binary()
        .map(|path| format!("доступен: {}", path.display()))
        .unwrap_or_else(|| {
            "не установлен (будет скачан автоматически при загрузке модели)".to_string()
        });
    let espeak_status = find_existing_espeak_runtime()
        .map(|runtime| format!("доступен: {}", runtime.binary_path.display()))
        .unwrap_or_else(|| "не найден".to_string());
    let installed_models_count = list_installed_models().len();
    let default_voices_count = load_default_voices().len();

    println!("OpenSpeech CLI v{}", env!("CARGO_PKG_VERSION"));
    println!(
        "Платформа: {}/{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    println!("Папка данных: {data_dir}");
    println!("Файл лога: {log_path}");
    println!("ffmpeg: {}", check_ffmpeg_availability());
    println!("Piper TTS: {piper_status}");
    println!("eSpeak NG: {espeak_status}");
    println!("Установлено моделей Hugging Face: {installed_models_count}");
    println!("Встроенных и локальных голосов: {default_voices_count}");
}

fn print_help(topic: HelpTopic) {
    match topic {
        HelpTopic::Root => {
            println!(
                "OpenSpeech CLI v{} — озвучка текста из командной строки

Использование:
  openspeech-cli [текст...] [флаги]
  openspeech-cli speak [текст...] [флаги]
  openspeech-cli voices [флаги]
  openspeech-cli models <подкоманда> [флаги]
  openspeech-cli status

Команды:
  speak     Озвучить текст (воспроизвести и/или сохранить в файл). Используется по умолчанию.
  voices    Показать список доступных голосов.
  models    Управление локальными моделями Piper TTS (Hugging Face).
  status    Показать диагностику окружения (ffmpeg, Piper, eSpeak NG, пути).
  help      Показать справку по команде.

Общие флаги:
  -h, --help     Показать справку
  -V, --version  Показать версию

Примеры:
  openspeech-cli \"Привет, мир!\"
  openspeech-cli \"Привет, мир!\" -v bing:ru-RU-DmitryNeural -o hello.opus
  echo \"Текст из трубы\" | openspeech-cli -o out.wav --speed 1.2
  openspeech-cli voices --lang ru --online
  openspeech-cli models catalog --lang ru",
                env!("CARGO_PKG_VERSION")
            );
        }
        HelpTopic::Speak => {
            println!(
                "Использование:
  openspeech-cli speak [текст...] [флаги]
  openspeech-cli [текст...] [флаги]

Флаги:
  -f, --file <ПУТЬ>     Прочитать текст из файла ('-' — из stdin)
      --stdin           Прочитать текст из stdin
  -v, --voice <ГОЛОС>   Ключ или имя голоса (по умолчанию: streamlabs:Maxim)
  -o, --output <ПУТЬ>   Сохранить аудио в файл (без этого флага аудио сразу играет)
  -F, --format <ФОРМАТ> mp3 | wav | ogg | opus (иначе определяется по расширению -o или opus)
  -s, --speed <ЧИСЛО>   Скорость 0.5..=2.0 (по умолчанию: 1.0)
      --volume <ЧИСЛО>  Громкость воспроизведения 0.0..=1.5 (по умолчанию: 1.0)
      --play            Воспроизвести аудио даже при сохранении в файл
      --no-play         Не воспроизводить аудио
      --online          Загрузить полный список голосов из онлайн-API для поиска
  -q, --quiet           Не выводить сообщения о прогрессе в stderr
  -h, --help            Показать эту справку"
            );
        }
        HelpTopic::Voices => {
            println!(
                "Использование:
  openspeech-cli voices [флаги]

Флаги:
      --online          Обновить список голосов из всех онлайн-API
  -p, --provider <ID>   Фильтр по провайдеру (streamlabs, bing, cerence, oddcast,
                        gtranslate, google_direct, ispeech, tiktok, voiceforge,
                        cepstral, huggingface, espeak_ng)
  -l, --lang <ТЕКСТ>    Фильтр по языку (например, ru, russian, русский, en)
  -s, --search <ТЕКСТ>  Поиск по имени, ID или ключу голоса
      --json            Вывести результат в формате JSON
  -h, --help            Показать эту справку"
            );
        }
        HelpTopic::Models => {
            println!(
                "Использование:
  openspeech-cli models list [--json]
  openspeech-cli models catalog [--lang <ТЕКСТ>] [--search <ТЕКСТ>] [--limit <N>] [--json]
  openspeech-cli models search <ЗАПРОС> [--limit <N>] [--json]
  openspeech-cli models inspect <AUTHOR/REPO> [--json]
  openspeech-cli models download <ID_ИЛИ_ИМЯ> [--repo <AUTHOR/REPO>]
  openspeech-cli models delete <ID>

Подкоманды:
  list      Показать установленные локальные модели (по умолчанию)
  catalog   Показать каталог rhasspy/piper-voices
  search    Найти репозитории на Hugging Face Hub
  inspect   Показать совместимые модели (.onnx + .onnx.json) в репозитории
  download  Скачать модель в локальную папку данных OpenSpeech
  delete    Удалить установленную модель"
            );
        }
        HelpTopic::Status => {
            println!(
                "Использование:
  openspeech-cli status

Выводит версию, пути данных и логов, а также доступность ffmpeg, Piper TTS и eSpeak NG."
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn parse_empty_args_shows_root_help() {
        let parsed = parse_cli_args(&[]).expect("should parse");
        assert_eq!(parsed, CliCommand::Help(HelpTopic::Root));
    }

    #[test]
    fn parse_implicit_speak_with_flags() {
        let args = to_args(&[
            "Привет",
            "мир",
            "-v",
            "bing:ru-RU-DmitryNeural",
            "-o",
            "out.wav",
            "--speed",
            "1.25",
            "--play",
        ]);
        let parsed = parse_cli_args(&args).expect("should parse speak");
        assert_eq!(
            parsed,
            CliCommand::Speak(SpeakOptions {
                text_parts: vec!["Привет".to_string(), "мир".to_string()],
                file_path: None,
                read_stdin: false,
                voice_query: "bing:ru-RU-DmitryNeural".to_string(),
                output_path: Some(PathBuf::from("out.wav")),
                format: None,
                speed: 1.25,
                volume: 1.0,
                play_mode: PlayMode::Always,
                online_voices: false,
                quiet: false,
            })
        );
    }

    #[test]
    fn parse_double_dash_allows_leading_minus_text() {
        let args = to_args(&["--", "-5", "градусов"]);
        let parsed = parse_cli_args(&args).expect("should parse");
        match parsed {
            CliCommand::Speak(options) => {
                assert_eq!(options.text_parts, vec!["-5", "градусов"]);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parse_rejects_conflicting_text_sources() {
        let args = to_args(&["Привет", "--file", "input.txt"]);
        assert!(parse_cli_args(&args).is_err());
    }

    #[test]
    fn parse_rejects_out_of_range_speed() {
        let args = to_args(&["Привет", "--speed", "3.0"]);
        assert!(parse_cli_args(&args).is_err());
    }

    #[test]
    fn parse_voices_and_models_subcommands() {
        let voices_args = to_args(&["voices", "--online", "-p", "bing", "-l", "ru", "--json"]);
        assert_eq!(
            parse_cli_args(&voices_args).expect("voices parse"),
            CliCommand::Voices(VoicesOptions {
                online: true,
                provider: Some(TtsProvider::BingTranslator),
                lang_filter: Some("ru".to_string()),
                search_query: None,
                json: true,
            })
        );

        let models_args = to_args(&[
            "models",
            "download",
            "ru_RU-dmitri-medium",
            "--repo",
            "rhasspy/piper-voices",
        ]);
        assert_eq!(
            parse_cli_args(&models_args).expect("models parse"),
            CliCommand::Models(ModelsCommand::Download {
                model_query: "ru_RU-dmitri-medium".to_string(),
                repo_id: Some("rhasspy/piper-voices".to_string()),
            })
        );
    }

    #[test]
    fn resolve_output_format_prefers_explicit_then_extension() {
        let wav_path = PathBuf::from("speech.wav");
        assert_eq!(resolve_output_format(&wav_path, None), AudioFormat::Wav);
        assert_eq!(
            resolve_output_format(&wav_path, Some(AudioFormat::Mp3)),
            AudioFormat::Mp3
        );
        let no_ext_path = PathBuf::from("speech");
        assert_eq!(resolve_output_format(&no_ext_path, None), AudioFormat::Opus);
    }

    #[test]
    fn resolve_voice_matches_key_then_streamlabs_vid() {
        let voices = vec![
            VoiceInfo {
                vid: "Maxim".to_string(),
                name: "Maxim".to_string(),
                flag: "RU".to_string(),
                lang: "Russian".to_string(),
                accent: String::new(),
                gender: "M".to_string(),
                provider: TtsProvider::Oddcast,
            },
            VoiceInfo {
                vid: "Maxim".to_string(),
                name: "Maxim".to_string(),
                flag: "RU".to_string(),
                lang: "Russian".to_string(),
                accent: String::new(),
                gender: "M".to_string(),
                provider: TtsProvider::Streamlabs,
            },
        ];

        let by_vid = resolve_voice(&voices, "maxim").expect("should resolve");
        assert_eq!(by_vid.provider, TtsProvider::Streamlabs);

        let by_key = resolve_voice(&voices, "oddcast:Maxim").expect("should resolve");
        assert_eq!(by_key.provider, TtsProvider::Oddcast);
    }
}
