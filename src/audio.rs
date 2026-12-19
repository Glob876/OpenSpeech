use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink, Source};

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
    let mut command = Command::new("ffmpeg");
    command
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    match command.output() {
        Ok(output) if output.status.success() => {
            let stdout_text = String::from_utf8_lossy(&output.stdout);
            let first_line = stdout_text.lines().next().unwrap_or("ffmpeg доступен").trim();
            format!("доступен ({first_line})")
        }
        Ok(output) => {
            let exit_code = output.status.code();
            let stderr_text = String::from_utf8_lossy(&output.stderr);
            format!(
                "ошибка запуска (код {exit_code:?}): {}",
                stderr_text.trim()
            )
        }
        Err(error) => format!("не найден или не запускается ({error})"),
    }
}

pub fn convert_audio_to_format(audio_bytes: &[u8], format: AudioFormat) -> Result<Vec<u8>, String> {
    if audio_bytes.is_empty() {
        let message = "Исходные аудиоданные пусты — нечего сохранять".to_string();
        logger::error(&message);
        return Err(message);
    }

    let input_is_wav = is_wav_audio(audio_bytes);
    let input_format_arg = if input_is_wav { "wav" } else { "mp3" };
    let input_summary = describe_audio_bytes(audio_bytes);
    logger::info(format!(
        "Конвертация аудио -> {} (вход: {input_summary})",
        format.label()
    ));

    let converted_bytes = match format {
        AudioFormat::Mp3 => {
            if !input_is_wav {
                logger::info("Конвертация MP3: прямое копирование без перекодирования");
                audio_bytes.to_vec()
            } else {
                transcode_with_ffmpeg(
                    audio_bytes,
                    input_format_arg,
                    "mp3",
                    &["-c:a", "libmp3lame", "-q:a", "2", "-f", "mp3"],
                )?
            }
        }
        AudioFormat::Wav => {
            if input_is_wav {
                if audio_bytes.len() <= WAV_HEADER_SIZE_BYTES {
                    let message = format!(
                        "Исходный WAV не содержит аудиоданных ({} Б)",
                        audio_bytes.len()
                    );
                    logger::error(&message);
                    return Err(message);
                }
                logger::info("Конвертация WAV: прямое копирование без перекодирования");
                audio_bytes.to_vec()
            } else {
                encode_wav_from_audio(audio_bytes)?
            }
        }
        AudioFormat::Ogg => transcode_with_ffmpeg(
            audio_bytes,
            input_format_arg,
            "ogg",
            &["-c:a", "libvorbis", "-q:a", "5", "-f", "ogg"],
        )?,
        AudioFormat::Opus => transcode_with_ffmpeg(
            audio_bytes,
            input_format_arg,
            "opus",
            &["-c:a", "libopus", "-b:a", "64k", "-f", "opus"],
        )?,
    };

    if converted_bytes.is_empty() {
        let message = format!("После конвертации в {} получился пустой файл", format.label());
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
        "Конвертация в {} завершена (выход: {output_summary})",
        format.label()
    ));

    Ok(converted_bytes)
}

fn encode_wav_from_audio(audio_bytes: &[u8]) -> Result<Vec<u8>, String> {
    if audio_bytes.is_empty() {
        return Err("Исходные аудиоданные пусты — невозможно создать WAV".to_string());
    }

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

    let samples: Vec<i16> = decoder.collect();
    if samples.is_empty() {
        let message =
            "Не удалось извлечь аудиосемплы при кодировании WAV (декодер вернул 0 семплов)"
                .to_string();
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

    let mut command = Command::new("ffmpeg");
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

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    logger::info(format!(
        "Запуск ffmpeg: input={} ({} Б), format={input_format}->{output_extension}, args={codec_args:?}",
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
            let result = convert_audio_to_format(&[], format);
            assert!(result.is_err());
        }
    }

    #[test]
    fn convert_rejects_header_only_wav() {
        let mut header_only = vec![0u8; WAV_HEADER_SIZE_BYTES];
        header_only[0..4].copy_from_slice(b"RIFF");
        header_only[8..12].copy_from_slice(b"WAVE");
        let result = convert_audio_to_format(&header_only, AudioFormat::Wav);
        assert!(result.is_err());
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
