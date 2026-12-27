# OpenSpeech

A cross-platform desktop text-to-speech (TTS) application built in Rust with `eframe`/`egui` and `rodio`.

OpenSpeech combines online TTS providers (defaulting to Amazon Polly's Russian **Maxim** voice) with offline synthesis via **Piper TTS** models from Hugging Face and **eSpeak NG**.

**Current version:** `0.1.0-beta.1` (public beta). See [CHANGELOG.md](CHANGELOG.md) for release notes.

> Note: The application UI is currently in Russian.

## Features

- **Multiple TTS providers**:
  - **Online via [lazypy.ro](https://lazypy.ro/tts/)**: Streamlabs (Amazon Polly), Bing Neural, Cerence, Oddcast, Google Translate, iSpeech, TikTok, VoiceForge, and Cepstral.
  - **Online (direct)**: Google Translate TTS (`translate.google.com`).
  - **Offline — Piper TTS (Hugging Face)**: Built-in model manager to browse `rhasspy/piper-voices`, search Hugging Face Hub for ONNX repositories, or inspect any `author/repo` containing compatible `.onnx` + `.onnx.json` pairs.
  - **Offline — eSpeak NG**: Uses a system-installed `espeak-ng`, a binary placed next to the app, `OPENSPEECH_ESPEAK_BIN`, or an optional embedded bundle.
- **Voice browser**: 60 preloaded Amazon Polly voices plus built-in Bing Neural, Cerence, iSpeech, and Google Direct entries. Refresh online lists at any time, filter by language or provider, search by name, and pin favorites (`★`).
- **Long text handling**: Automatically splits text for online providers at UTF-8 character boundaries (preferring newlines, sentence endings, and whitespace), strips ID3v2 headers when concatenating MP3 chunks, and falls back to chunked HTTP `Range` downloads with retries on dropped connections.
- **Playback controls**: Play/stop last recording, adjust volume (`0.0–1.5`) and speed (`0.5x–2.0x`), and reset speed to `1.0x`.
- **Audio export**: Save as `MP3`, `WAV`, `OGG` (Vorbis), or `Opus` (default).
- **Session history**: Keeps the last 20 synthesized clips so you can replay them, load the text and voice back into the editor, or export them.
- **Themes & persistence**: Toggle between dark (default) and light themes; automatically saves and restores the last entered text.
- **Keyboard shortcut**: Press `Ctrl+Enter` (`Cmd+Enter` on macOS) to synthesize.

## Requirements

- **Rust** 1.88 or newer (Edition 2024, including stabilized `if-let` chains).
- **ffmpeg** (optional): required in `PATH` when exporting to `OGG` or `Opus`, or when transcoding `WAV` to `MP3`. Direct `MP3`→`MP3`, `WAV`→`WAV`, and `MP3`→`WAV` saves do not require `ffmpeg`.
- **eSpeak NG** (optional): needed only if you want offline eSpeak NG synthesis without embedding a bundle.
- **System font with Cyrillic glyphs** (for proper UI rendering):
  - Linux: Noto Sans (`/usr/share/fonts/noto/NotoSans-Regular.ttf`) or DejaVu Sans (`/usr/share/fonts/TTF/DejaVuSans.ttf`).
  - Windows: Segoe UI, Arial, Tahoma, or DejaVu Sans.
  - macOS: the system UI fonts already include Cyrillic glyphs.

On Linux, standard audio/GUI development libraries for `rodio`/`cpal` and `eframe` (e.g. ALSA dev headers) are required at build time.

## Building & Running

This is an application, so `Cargo.lock` is committed. Prefer `--locked` in CI and release builds.

```bash
git clone https://github.com/Glob876/OpenSpeech.git
cd OpenSpeech
cargo build --release --locked
```

Run in debug mode:

```bash
cargo run
```

Run unit tests:

```bash
cargo test --locked
```

CI runs `cargo fmt --check`, Clippy (`-D warnings`), builds, and tests on Linux, Windows, and macOS (Intel).

Tagged releases publish Linux x86_64 (AppImage and tar.gz), Windows x86_64 (NSIS installer and portable ZIP), and macOS Apple Silicon / Intel (`tar.gz` and `.app.zip`). macOS builds use an ad-hoc signature and are not notarized.

## CLI (`openspeech-cli`)

OpenSpeech also includes a command-line binary (`openspeech-cli`) built from the same shared library.

Build only the CLI without GUI dependencies (`eframe`/`rfd`):

```bash
cargo build --release --locked --no-default-features --bin openspeech-cli
```

Common commands:

```bash
# Synthesize and play immediately (defaults to streamlabs:Maxim)
openspeech-cli "Привет, мир!"

# Save to file (format is detected from extension, or defaults to opus)
openspeech-cli "Привет, мир!" -v bing:ru-RU-DmitryNeural -o hello.opus

# Read from stdin or file, adjust speed, and also play back
echo "Проверка звука" | openspeech-cli -o out.wav --speed 1.2 --play
openspeech-cli --file notes.txt -o notes.mp3 --format mp3

# List and filter voices (add --online to refresh from online APIs)
openspeech-cli voices --lang ru --online
openspeech-cli voices --provider bing --json

# Manage local Piper TTS (Hugging Face) models
openspeech-cli models list
openspeech-cli models catalog --lang ru
openspeech-cli models search piper
openspeech-cli models inspect rhasspy/piper-voices
openspeech-cli models download <model_id_or_name>
openspeech-cli models delete <model_id>

# Environment diagnostics (paths, ffmpeg, Piper, eSpeak NG)
openspeech-cli status
```

Run `openspeech-cli --help` or `openspeech-cli <command> --help` for full option details.

## Optional: Embedding eSpeak NG

OpenSpeech builds cleanly without any vendored binaries. If you want a self-contained binary with eSpeak NG embedded, pack a prebuilt eSpeak NG directory into `vendor/espeak-ng/` using the helper script:

```bash
./scripts/pack_espeak_bundle.sh <path_to_espeak-ng_dir> [windows|linux] [--slim]
```

Expected contents of `<path_to_espeak-ng_dir>`:

- **Windows**: `espeak-ng.exe`, required `*.dll` files, and `espeak-ng-data/`.
- **Linux**: `espeak-ng`, `libespeak-ng.so*`, and `espeak-ng-data/`.

`--slim` includes only core data files and a subset of dictionaries (`ru`, `en`, `uk`, `de`, `fr`, `es`, `it`, `pl`, `tr`, `ja`, `cmn`).

`build.rs` automatically detects the archive under `vendor/espeak-ng/` (or via `OPENSPEECH_ESPEAK_BUNDLE`) and embeds it into the binary. At runtime, OpenSpeech extracts the bundle to the user data directory on first use.

## Optional: Embedding ffmpeg

By default, OpenSpeech uses a system `ffmpeg` (or a binary placed next to the executable / `OPENSPEECH_FFMPEG_BIN`) when exporting to `OGG`, `Opus`, `MP3` from `WAV`, or non-`1.0x` compressed formats. You can embed `ffmpeg` using the same mechanism as eSpeak NG:

```bash
./scripts/pack_ffmpeg_bundle.sh <path_to_ffmpeg_binary_or_dir> [windows|linux|macos]
```

`build.rs` automatically detects the archive under `vendor/ffmpeg/` (for example `vendor/ffmpeg/ffmpeg-windows-x86_64.tar.gz` or `.zip`, or via `OPENSPEECH_FFMPEG_BUNDLE`) and extracts it to `<data_dir>/ffmpeg/` on first use.

## Environment Variables

| Variable | Purpose |
| --- | --- |
| `OPENSPEECH_ESPEAK_BUNDLE` | Explicit path to an eSpeak NG `.tar.gz` (or `.zip` on Windows) archive to embed at build time. |
| `OPENSPEECH_ESPEAK_BIN` | Override path to an `espeak-ng` executable at runtime. |
| `OPENSPEECH_FFMPEG_BUNDLE` | Explicit path to an `ffmpeg` `.tar.gz` (or `.zip` on Windows) archive to embed at build time. |
| `OPENSPEECH_FFMPEG_BIN` | Override path to an `ffmpeg` executable at runtime. |
| `OPENSPEECH_SCREENSHOT` | Save a PPM screenshot after 3 rendered frames and exit. |

## Data & Configuration Paths

- **Last input text**:
  - Linux: `$XDG_CONFIG_HOME/openspeech/last_text.txt` (default: `~/.config/openspeech/last_text.txt`)
  - Windows: `%APPDATA%\openspeech\last_text.txt`
  - macOS: `$XDG_CONFIG_HOME/openspeech/last_text.txt` (default: `~/.config/openspeech/last_text.txt`)
- **Piper runtime, downloaded Hugging Face models (`hf_models/`), and extracted eSpeak NG bundle (`espeak-ng/`)**:
  - Linux: `$XDG_DATA_HOME/openspeech/` (default: `~/.local/share/openspeech/`)
  - Windows: `%LOCALAPPDATA%\openspeech\` (fallback: `%APPDATA%\openspeech\`)
  - macOS: `$XDG_DATA_HOME/openspeech/` (default: `~/.local/share/openspeech/`)
- **Logs (`openspeech.log`, rotated to `openspeech.old.log` at 5 MB)**:
  - Linux: `$XDG_STATE_HOME/openspeech/logs/` (default: `~/.local/state/openspeech/logs/`)
  - Windows: `%LOCALAPPDATA%\openspeech\logs\` (fallback: `%APPDATA%\openspeech\logs\`)
  - macOS: `~/Library/Logs/OpenSpeech/`

Use the **«Папка логов»** button in the bottom status bar to open the log folder in your system file manager.

When downloading your first Hugging Face model, OpenSpeech automatically downloads the Piper TTS binary (`2023.11.14-2`) into the data directory if `piper` is not already available on your system.

## Third-Party Notes

- Online voices rely on third-party endpoints (`lazypy.ro`, `translate.google.com`) whose availability, rate limits, and terms of service are outside this project's control.
- The source code in this repository is licensed under the MIT License. External binaries and voice models (such as eSpeak NG, Piper TTS, and Hugging Face models) are **not** included in this repository and remain subject to their respective licenses (for example, GPL-3.0 for eSpeak NG).

## License

This project is licensed under the [MIT License](LICENSE).
