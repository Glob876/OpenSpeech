use std::io::{Cursor, Read, Write};
use std::process::{Command, Stdio};

use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink, Source};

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

pub fn convert_audio_to_format(audio_bytes: &[u8], format: AudioFormat) -> Result<Vec<u8>, String> {
    let input_is_wav = is_wav_audio(audio_bytes);
    let input_format_arg = if input_is_wav { "wav" } else { "mp3" };

    match format {
        AudioFormat::Mp3 => {
            if !input_is_wav {
                Ok(audio_bytes.to_vec())
            } else {
                transcode_with_ffmpeg(
                    audio_bytes,
                    input_format_arg,
                    &["-c:a", "libmp3lame", "-q:a", "2", "-f", "mp3"],
                )
            }
        }
        AudioFormat::Wav => {
            if input_is_wav {
                Ok(audio_bytes.to_vec())
            } else {
                encode_wav_from_audio(audio_bytes)
            }
        }
        AudioFormat::Ogg => transcode_with_ffmpeg(
            audio_bytes,
            input_format_arg,
            &["-c:a", "libvorbis", "-q:a", "5", "-f", "ogg"],
        ),
        AudioFormat::Opus => transcode_with_ffmpeg(
            audio_bytes,
            input_format_arg,
            &["-c:a", "libopus", "-b:a", "64k", "-f", "opus"],
        ),
    }
}

fn encode_wav_from_audio(audio_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let cursor = Cursor::new(audio_bytes.to_vec());
    let decoder = Decoder::new(cursor)
        .map_err(|error| format!("Не удалось декодировать аудио для WAV: {error}"))?;

    let channels = decoder.channels();
    let sample_rate = decoder.sample_rate();
    let samples: Vec<i16> = decoder.collect();

    let data_byte_len = (samples.len() * 2) as u32;
    let riff_chunk_size = 36 + data_byte_len;
    let byte_rate = sample_rate * u32::from(channels) * 2;
    let block_align = channels * 2;

    let mut wav_bytes = Vec::with_capacity(44 + data_byte_len as usize);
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
    codec_args: &[&str],
) -> Result<Vec<u8>, String> {
    let mut command = Command::new("ffmpeg");
    command
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-f")
        .arg(input_format)
        .arg("-i")
        .arg("pipe:0")
        .args(codec_args)
        .arg("pipe:1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = command.spawn().map_err(|error| {
        format!("Для экспорта в этот формат требуется ffmpeg (не удалось запустить: {error})")
    })?;

    let input_bytes = audio_bytes.to_vec();
    let stdin_handle = child.stdin.take().map(|mut stdin| {
        std::thread::spawn(move || stdin.write_all(&input_bytes))
    });

    let stderr_handle = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            text
        })
    });

    let mut output_bytes = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        stdout
            .read_to_end(&mut output_bytes)
            .map_err(|error| format!("Не удалось прочитать результат ffmpeg: {error}"))?;
    }

    if let Some(handle) = stdin_handle {
        if let Ok(Err(error)) = handle.join() {
            return Err(format!("Не удалось передать аудио в ffmpeg: {error}"));
        }
    }

    let stderr_text = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();

    let exit_status = child
        .wait()
        .map_err(|error| format!("Ошибка ожидания завершения ffmpeg: {error}"))?;

    if !exit_status.success() {
        let trimmed = stderr_text.trim();
        return Err(format!("ffmpeg завершился с ошибкой: {trimmed}"));
    }

    if output_bytes.is_empty() {
        return Err("ffmpeg вернул пустой файл".to_string());
    }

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
}
