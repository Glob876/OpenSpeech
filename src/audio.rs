use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink, Source};

use crate::ffmpeg::{
    ensure_ffmpeg_binary, find_existing_ffmpeg_binary, has_embedded_ffmpeg_bundle,
};
use crate::logger;

const WAV_HEADER_SIZE_BYTES: usize = 44;
static FFMPEG_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempFileGuard {
    path: PathBuf,
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFormat {
    Mp3,
    Wav,
    Ogg,
    Opus,
}

impl AudioFormat {
    pub const ALL: [AudioFormat; 4] = [
        AudioFormat::Mp3,
        AudioFormat::Wav,
        AudioFormat::Ogg,
        AudioFormat::Opus,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AudioFormat::Mp3 => "MP3",
            AudioFormat::Wav => "WAV",
            AudioFormat::Ogg => "OGG",
            AudioFormat::Opus => "Opus",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            AudioFormat::Mp3 => "mp3",
            AudioFormat::Wav => "wav",
            AudioFormat::Ogg => "ogg",
            AudioFormat::Opus => "opus",
        }
    }

    pub fn filter_name(self) -> &'static str {
        match self {
            AudioFormat::Mp3 => "MP3 аудио",
            AudioFormat::Wav => "WAV (без сжатия)",
            AudioFormat::Ogg => "OGG Vorbis",
            AudioFormat::Opus => "Opus аудио",
        }
    }

    pub fn from_name(raw_name: &str) -> Option<Self> {
        let normalized = raw_name.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "mp3" => Some(AudioFormat::Mp3),
            "wav" | "wave" => Some(AudioFormat::Wav),
            "ogg" | "vorbis" => Some(AudioFormat::Ogg),
            "opus" => Some(AudioFormat::Opus),
            _ => None,
        }
    }
}

pub struct AudioPlayer {
    _stream: OutputStream,
    stream_handle: OutputStreamHandle,
    current_sink: Option<Sink>,
}

impl AudioPlayer {
    pub fn try_new() -> Result<Self, String> {
        let (stream, stream_handle) = OutputStream::try_default()
            .map_err(|error| format!("Не удалось открыть аудиоустройство: {error}"))?;

        Ok(Self {
            _stream: stream,
            stream_handle,
            current_sink: None,
        })
    }

    pub fn play(&mut self, audio_bytes: Vec<u8>, volume: f32, speed: f32) -> Result<(), String> {
        self.stop();

        let cursor = Cursor::new(audio_bytes);
        let source = Decoder::new(cursor)
            .map_err(|error| format!("Не удалось декодировать аудио: {error}"))?;

        let sink = Sink::try_new(&self.stream_handle)
            .map_err(|error| format!("Не удалось создать аудиопоток: {error}"))?;

        sink.set_volume(volume);
        sink.set_speed(speed);
        sink.append(source);
        sink.play();

        self.current_sink = Some(sink);
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(sink) = self.current_sink.take() {
            sink.stop();
        }
    }

    pub fn set_volume(&self, volume: f32) {
        if let Some(sink) = &self.current_sink {
            sink.set_volume(volume);
        }
    }

    pub fn set_speed(&self, speed: f32) {
        if let Some(sink) = &self.current_sink {
            sink.set_speed(speed);
        }
    }

    pub fn is_playing(&self) -> bool {
        match &self.current_sink {
            Some(sink) => !sink.empty(),
            None => false,
        }
    }

    pub fn wait_until_end(&self) {
        if let Some(sink) = &self.current_sink {
            sink.sleep_until_end();
        }
    }
}

pub fn is_wav_audio(audio_bytes: &[u8]) -> bool {
    audio_bytes.len() >= 12 && &audio_bytes[0..4] == b"RIFF" && &audio_bytes[8..12] == b"WAVE"
}

pub fn describe_audio_bytes(audio_bytes: &[u8]) -> String {
    let byte_len = audio_bytes.len();
    let header_len = byte_len.min(12);
    let header_hex: Vec<String> = audio_bytes[..header_len]
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    let header_text = header_hex.join(" ");

    let detected_kind = if is_wav_audio(audio_bytes) {
        "WAV"
    } else if audio_bytes.len() >= 3 && &audio_bytes[0..3] == b"ID3" {
        "MP3 (ID3)"
    } else if audio_bytes.len() >= 2 && audio_bytes[0] == 0xFF && (audio_bytes[1] & 0xE0) == 0xE0 {
        "MP3 (frame sync)"
    } else if audio_bytes.len() >= 4 && &audio_bytes[0..4] == b"OggS" {
        "Ogg/Opus"
    } else if byte_len == 0 {
        "пусто"
    } else {
        "неизвестный формат"
    };

    format!("{detected_kind}, {byte_len} Б, начало: [{header_text}]")
}

pub fn check_ffmpeg_availability() -> String {
    let Some(binary_path) = find_existing_ffmpeg_binary() else {
        if has_embedded_ffmpeg_bundle() {
            return "встроен в программу (будет распакован при первом сохранении)".to_string();
        }
        return "не найден (установите в систему, положите рядом с exe или вшейте через vendor/ffmpeg/)".to_string();
    };

    let mut command = Command::new(&binary_path);
    command
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(binary_dir) = binary_path.parent() {
        command.current_dir(binary_dir);
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    match command.output() {
        Ok(output) if output.status.success() => {
            let stdout_text = String::from_utf8_lossy(&output.stdout);
            let first_line = stdout_text
                .lines()
                .next()
                .unwrap_or("ffmpeg доступен")
                .trim();
            format!("доступен: {} ({first_line})", binary_path.display())
        }
        Ok(output) => {
            let exit_code = output.status.code();
            let stderr_text = String::from_utf8_lossy(&output.stderr);
            format!(
                "ошибка запуска {} (код {exit_code:?}): {}",
                binary_path.display(),
                stderr_text.trim()
            )
        }
        Err(error) => format!("не запускается {} ({error})", binary_path.display()),
    }
}

pub fn normalize_playback_speed(speed: f32) -> f32 {
    if !speed.is_finite() {
        return 1.0;
    }
    speed.clamp(0.5, 2.0)
}

pub fn is_default_speed(speed: f32) -> bool {
    let normalized = normalize_playback_speed(speed);
    (normalized - 1.0).abs() < 0.005
}

pub fn convert_audio_to_format(
    audio_bytes: &[u8],
    format: AudioFormat,
    speed: f32,
) -> Result<Vec<u8>, String> {
    if audio_bytes.is_empty() {
        let message = "Исходные аудиоданные пусты — нечего сохранять".to_string();
        logger::error(&message);
        return Err(message);
    }

    let safe_speed = normalize_playback_speed(speed);
    let apply_speed_change = !is_default_speed(safe_speed);
    let input_is_wav = is_wav_audio(audio_bytes);
    let input_summary = describe_audio_bytes(audio_bytes);
    logger::info(format!(
        "Конвертация аудио -> {} (скорость: {safe_speed:.2}x, вход: {input_summary})",
        format.label()
    ));

    let effective_input: Vec<u8>;
    let source_bytes: &[u8];
    let source_is_wav: bool;

    if apply_speed_change {
        effective_input = encode_wav_from_audio(audio_bytes, safe_speed)?;
        source_bytes = &effective_input;
        source_is_wav = true;
    } else {
        source_bytes = audio_bytes;
        source_is_wav = input_is_wav;
    }

    let input_format_arg = if source_is_wav { "wav" } else { "mp3" };

    let converted_bytes = match format {
        AudioFormat::Mp3 => {
            if !source_is_wav {
                logger::info("Конвертация MP3: прямое копирование без перекодирования");
                source_bytes.to_vec()
            } else {
                transcode_with_ffmpeg(
                    source_bytes,
                    input_format_arg,
                    "mp3",
                    &["-c:a", "libmp3lame", "-q:a", "2", "-f", "mp3"],
                )?
            }
        }
        AudioFormat::Wav => {
            if source_is_wav {
                if source_bytes.len() <= WAV_HEADER_SIZE_BYTES {
                    let message = format!(
                        "Исходный WAV не содержит аудиоданных ({} Б)",
                        source_bytes.len()
                    );
                    logger::error(&message);
                    return Err(message);
                }
                if apply_speed_change {
                    logger::info("Конвертация WAV: скорость применена через передискретизацию");
                } else {
                    logger::info("Конвертация WAV: прямое копирование без перекодирования");
                }
                source_bytes.to_vec()
            } else {
                encode_wav_from_audio(source_bytes, 1.0)?
            }
        }
        AudioFormat::Ogg => transcode_with_ffmpeg(
            source_bytes,
            input_format_arg,
            "ogg",
            &["-c:a", "libvorbis", "-q:a", "5", "-f", "ogg"],
        )?,
        AudioFormat::Opus => transcode_with_ffmpeg(
            source_bytes,
            input_format_arg,
            "opus",
            &["-c:a", "libopus", "-b:a", "64k", "-f", "opus"],
        )?,
    };

    if converted_bytes.is_empty() {
        let message = format!(
            "После конвертации в {} получился пустой файл",
            format.label()
        );
        logger::error(&message);
        return Err(message);
    }

    if format == AudioFormat::Wav && converted_bytes.len() <= WAV_HEADER_SIZE_BYTES {
        let message = format!(
            "После конвертации в WAV получился файл без аудиосемплов ({} Б)",
            converted_bytes.len()
        );
        logger::error(&message);
        return Err(message);
    }

    let output_summary = describe_audio_bytes(&converted_bytes);
    logger::info(format!(
        "Конвертация в {} завершена (скорость: {safe_speed:.2}x, выход: {output_summary})",
        format.label()
    ));

    Ok(converted_bytes)
}

fn resample_samples_for_speed(input_samples: &[i16], channels: u16, speed: f32) -> Vec<i16> {
    let safe_speed = normalize_playback_speed(speed);
    if is_default_speed(safe_speed) {
        return input_samples.to_vec();
    }

    let channel_count = usize::from(channels);
    if channel_count == 0 {
        return Vec::new();
    }

    let input_frames = input_samples.len() / channel_count;
    if input_frames == 0 {
        return Vec::new();
    }

    let speed_factor = f64::from(safe_speed);
    let output_frames_f64 = ((input_frames as f64) / speed_factor).round().max(1.0);
    let output_frames = output_frames_f64 as usize;
    let max_input_frame_index = input_frames - 1;
    let min_sample_value = f64::from(i16::MIN);
    let max_sample_value = f64::from(i16::MAX);

    let mut output_samples = Vec::with_capacity(output_frames.saturating_mul(channel_count));

    for out_frame in 0..output_frames {
        let source_position = (out_frame as f64) * speed_factor;
        let frame_a = (source_position.floor() as usize).min(max_input_frame_index);
        let frame_b = (frame_a + 1).min(max_input_frame_index);
        let fraction = (source_position - (frame_a as f64)).clamp(0.0, 1.0);

        let base_index_a = frame_a * channel_count;
        let base_index_b = frame_b * channel_count;

        for channel_index in 0..channel_count {
            let sample_a = f64::from(input_samples[base_index_a + channel_index]);
            let sample_b = f64::from(input_samples[base_index_b + channel_index]);
            let interpolated = sample_a + (sample_b - sample_a) * fraction;
            let clamped = interpolated
                .round()
                .clamp(min_sample_value, max_sample_value) as i16;
            output_samples.push(clamped);
        }
    }

    output_samples
}

fn encode_wav_from_audio(audio_bytes: &[u8], speed: f32) -> Result<Vec<u8>, String> {
    if audio_bytes.is_empty() {
        return Err("Исходные аудиоданные пусты — невозможно создать WAV".to_string());
    }

    let safe_speed = normalize_playback_speed(speed);
    let cursor = Cursor::new(audio_bytes.to_vec());
    let decoder = Decoder::new(cursor).map_err(|error| {
        let message = format!("Не удалось декодировать аудио для WAV: {error}");
        logger::error(&message);
        message
    })?;

    let channels = decoder.channels();
    let sample_rate = decoder.sample_rate();
    if channels == 0 || sample_rate == 0 {
        let message = format!(
            "Декодер вернул некорректные параметры аудио для WAV (каналов: {channels}, частота: {sample_rate})"
        );
        logger::error(&message);
        return Err(message);
    }

    let decoded_samples: Vec<i16> = decoder.collect();
    if decoded_samples.is_empty() {
        let message =
            "Не удалось извлечь аудиосемплы при кодировании WAV (декодер вернул 0 семплов)"
                .to_string();
        logger::error(&message);
        return Err(message);
    }

    let samples = if is_default_speed(safe_speed) {
        decoded_samples
    } else {
        let input_count = decoded_samples.len();
        let resampled = resample_samples_for_speed(&decoded_samples, channels, safe_speed);
        logger::info(format!(
            "Применена скорость {safe_speed:.2}x при кодировании WAV: семплов {input_count} -> {}",
            resampled.len()
        ));
        resampled
    };

    if samples.is_empty() {
        let message = "После изменения скорости не осталось аудиосемплов".to_string();
        logger::error(&message);
        return Err(message);
    }

    let sample_bytes_usize = samples
        .len()
        .checked_mul(2)
        .ok_or_else(|| "Аудиоданные слишком велики для формата WAV".to_string())?;
    let data_byte_len = u32::try_from(sample_bytes_usize)
        .map_err(|_| "Аудиоданные превышают ограничение размера WAV (4 ГБ)".to_string())?;
    let riff_chunk_size = 36u32
        .checked_add(data_byte_len)
        .ok_or_else(|| "Аудиоданные превышают ограничение размера RIFF".to_string())?;
    let byte_rate = sample_rate
        .saturating_mul(u32::from(channels))
        .saturating_mul(2);
    let block_align = channels.saturating_mul(2);

    logger::info(format!(
        "Кодирование WAV через rodio: каналов={channels}, частота={sample_rate} Гц, семплов={}",
        samples.len()
    ));

    let mut wav_bytes = Vec::with_capacity(WAV_HEADER_SIZE_BYTES + sample_bytes_usize);
    wav_bytes.extend_from_slice(b"RIFF");
    wav_bytes.extend_from_slice(&riff_chunk_size.to_le_bytes());
    wav_bytes.extend_from_slice(b"WAVE");
    wav_bytes.extend_from_slice(b"fmt ");
    wav_bytes.extend_from_slice(&16u32.to_le_bytes());
    wav_bytes.extend_from_slice(&1u16.to_le_bytes());
    wav_bytes.extend_from_slice(&channels.to_le_bytes());
    wav_bytes.extend_from_slice(&sample_rate.to_le_bytes());
    wav_bytes.extend_from_slice(&byte_rate.to_le_bytes());
    wav_bytes.extend_from_slice(&block_align.to_le_bytes());
    wav_bytes.extend_from_slice(&16u16.to_le_bytes());
    wav_bytes.extend_from_slice(b"data");
    wav_bytes.extend_from_slice(&data_byte_len.to_le_bytes());

    for sample in samples {
        wav_bytes.extend_from_slice(&sample.to_le_bytes());
    }

    Ok(wav_bytes)
}

fn transcode_with_ffmpeg(
    audio_bytes: &[u8],
    input_format: &str,
    output_extension: &str,
    codec_args: &[&str],
) -> Result<Vec<u8>, String> {
    let timestamp_nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let sequence = FFMPEG_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let process_id = std::process::id();
    let temp_dir = std::env::temp_dir();

    let input_path = temp_dir.join(format!(
        "openspeech_ffmpeg_in_{process_id}_{timestamp_nanos}_{sequence}.{input_format}"
    ));
    let output_path = temp_dir.join(format!(
        "openspeech_ffmpeg_out_{process_id}_{timestamp_nanos}_{sequence}.{output_extension}"
    ));

    let _input_guard = TempFileGuard {
        path: input_path.clone(),
    };
    let _output_guard = TempFileGuard {
        path: output_path.clone(),
    };

    fs::write(&input_path, audio_bytes).map_err(|error| {
        let message = format!(
            "Не удалось записать временный файл для ffmpeg ({}): {error}",
            input_path.display()
        );
        logger::error(&message);
        message
    })?;

    let ffmpeg_binary_path = ensure_ffmpeg_binary()?;

    let mut command = Command::new(&ffmpeg_binary_path);
    command
        .arg("-y")
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-f")
        .arg(input_format)
        .arg("-i")
        .arg(&input_path)
        .args(codec_args)
        .arg(&output_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(binary_dir) = ffmpeg_binary_path.parent() {
        command.current_dir(binary_dir);
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    logger::info(format!(
        "Запуск ffmpeg ({}): input={} ({} Б), format={input_format}->{output_extension}, args={codec_args:?}",
        ffmpeg_binary_path.display(),
        input_path.display(),
        audio_bytes.len()
    ));

    let output = command.output().map_err(|error| {
        let message =
            format!("Для экспорта в этот формат требуется ffmpeg (не удалось запустить: {error})");
        logger::error(&message);
        message
    })?;

    let stderr_text = String::from_utf8_lossy(&output.stderr);
    let trimmed_stderr = stderr_text.trim();
    if !trimmed_stderr.is_empty() {
        logger::warn(format!("ffmpeg stderr: {trimmed_stderr}"));
    }

    if !output.status.success() {
        let exit_code = output.status.code();
        let message = format!("ffmpeg завершился с ошибкой (код {exit_code:?}): {trimmed_stderr}");
        logger::error(&message);
        return Err(message);
    }

    let output_bytes = fs::read(&output_path).map_err(|error| {
        let message = format!(
            "Не удалось прочитать результат ffmpeg ({}): {error}",
            output_path.display()
        );
        logger::error(&message);
        message
    })?;

    if output_bytes.is_empty() {
        let message = "ffmpeg вернул пустой файл".to_string();
        logger::error(&message);
        return Err(message);
    }

    logger::info(format!(
        "ffmpeg завершился успешно: получено {} Б",
        output_bytes.len()
    ));

    Ok(output_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_format_metadata_is_valid() {
        assert_eq!(AudioFormat::Wav.extension(), "wav");
        assert_eq!(AudioFormat::Ogg.extension(), "ogg");
        assert_eq!(AudioFormat::Opus.extension(), "opus");
        assert_eq!(AudioFormat::Mp3.extension(), "mp3");
    }

    #[test]
    fn convert_rejects_empty_input() {
        for format in AudioFormat::ALL {
            let result = convert_audio_to_format(&[], format, 1.0);
            assert!(result.is_err());
        }
    }

    #[test]
    fn convert_rejects_header_only_wav() {
        let mut header_only = vec![0u8; WAV_HEADER_SIZE_BYTES];
        header_only[0..4].copy_from_slice(b"RIFF");
        header_only[8..12].copy_from_slice(b"WAVE");
        let result = convert_audio_to_format(&header_only, AudioFormat::Wav, 1.0);
        assert!(result.is_err());
    }

    #[test]
    fn resample_scales_length_for_half_and_double_speed() {
        let input_samples: Vec<i16> = (0..100).map(|index| index * 100).collect();

        let half_speed = resample_samples_for_speed(&input_samples, 1, 0.5);
        assert_eq!(half_speed.len(), 200);

        let double_speed = resample_samples_for_speed(&input_samples, 1, 2.0);
        assert_eq!(double_speed.len(), 50);

        let unchanged = resample_samples_for_speed(&input_samples, 1, 1.0);
        assert_eq!(unchanged, input_samples);
    }

    #[test]
    fn convert_wav_applies_speed_without_ffmpeg() {
        let frame_count: u32 = 1000;
        let sample_rate: u32 = 22050;
        let channels: u16 = 1;
        let data_byte_len = frame_count * 2;
        let riff_size = 36 + data_byte_len;
        let byte_rate = sample_rate * u32::from(channels) * 2;
        let block_align = channels * 2;

        let mut source_wav = Vec::with_capacity(WAV_HEADER_SIZE_BYTES + data_byte_len as usize);
        source_wav.extend_from_slice(b"RIFF");
        source_wav.extend_from_slice(&riff_size.to_le_bytes());
        source_wav.extend_from_slice(b"WAVE");
        source_wav.extend_from_slice(b"fmt ");
        source_wav.extend_from_slice(&16u32.to_le_bytes());
        source_wav.extend_from_slice(&1u16.to_le_bytes());
        source_wav.extend_from_slice(&channels.to_le_bytes());
        source_wav.extend_from_slice(&sample_rate.to_le_bytes());
        source_wav.extend_from_slice(&byte_rate.to_le_bytes());
        source_wav.extend_from_slice(&block_align.to_le_bytes());
        source_wav.extend_from_slice(&16u16.to_le_bytes());
        source_wav.extend_from_slice(b"data");
        source_wav.extend_from_slice(&data_byte_len.to_le_bytes());
        for index in 0..frame_count {
            let sample = ((index % 100) as i16) * 100;
            source_wav.extend_from_slice(&sample.to_le_bytes());
        }

        let slow_wav = convert_audio_to_format(&source_wav, AudioFormat::Wav, 0.5)
            .expect("0.5x wav conversion should succeed");
        let slow_data_bytes = slow_wav.len() - WAV_HEADER_SIZE_BYTES;
        assert_eq!(slow_data_bytes, (data_byte_len * 2) as usize);

        let fast_wav = convert_audio_to_format(&source_wav, AudioFormat::Wav, 2.0)
            .expect("2.0x wav conversion should succeed");
        let fast_data_bytes = fast_wav.len() - WAV_HEADER_SIZE_BYTES;
        assert_eq!(fast_data_bytes, (data_byte_len / 2) as usize);
    }

    #[test]
    fn convert_to_opus_and_mp3_with_speed_if_ffmpeg_available() {
        if !check_ffmpeg_availability().starts_with("доступен") {
            return;
        }

        let frame_count: u32 = 22050;
        let sample_rate: u32 = 22050;
        let channels: u16 = 1;
        let data_byte_len = frame_count * 2;
        let riff_size = 36 + data_byte_len;
        let byte_rate = sample_rate * u32::from(channels) * 2;
        let block_align = channels * 2;

        let mut source_wav = Vec::with_capacity(WAV_HEADER_SIZE_BYTES + data_byte_len as usize);
        source_wav.extend_from_slice(b"RIFF");
        source_wav.extend_from_slice(&riff_size.to_le_bytes());
        source_wav.extend_from_slice(b"WAVE");
        source_wav.extend_from_slice(b"fmt ");
        source_wav.extend_from_slice(&16u32.to_le_bytes());
        source_wav.extend_from_slice(&1u16.to_le_bytes());
        source_wav.extend_from_slice(&channels.to_le_bytes());
        source_wav.extend_from_slice(&sample_rate.to_le_bytes());
        source_wav.extend_from_slice(&byte_rate.to_le_bytes());
        source_wav.extend_from_slice(&block_align.to_le_bytes());
        source_wav.extend_from_slice(&16u16.to_le_bytes());
        source_wav.extend_from_slice(b"data");
        source_wav.extend_from_slice(&data_byte_len.to_le_bytes());
        for index in 0..frame_count {
            let sample = ((index % 100) as i16) * 120;
            source_wav.extend_from_slice(&sample.to_le_bytes());
        }

        for format in [AudioFormat::Mp3, AudioFormat::Ogg, AudioFormat::Opus] {
            let normal_bytes = convert_audio_to_format(&source_wav, format, 1.0)
                .expect("1.0x transcode should succeed");
            let slow_bytes = convert_audio_to_format(&source_wav, format, 0.5)
                .expect("0.5x transcode should succeed");
            assert!(!normal_bytes.is_empty());
            assert!(
                slow_bytes.len() > normal_bytes.len(),
                "0.5x output for {} should be larger than 1.0x ({} vs {})",
                format.label(),
                slow_bytes.len(),
                normal_bytes.len()
            );
        }
    }

    #[test]
    fn describe_audio_detects_headers() {
        let wav_bytes = b"RIFF\x24\x00\x00\x00WAVEfmt ";
        assert!(describe_audio_bytes(wav_bytes).starts_with("WAV"));
        let id3_bytes = b"ID3\x04\x00\x00\x00\x00\x00\x00";
        assert!(describe_audio_bytes(id3_bytes).starts_with("MP3 (ID3)"));
        assert!(describe_audio_bytes(&[]).starts_with("пусто"));
    }
}
