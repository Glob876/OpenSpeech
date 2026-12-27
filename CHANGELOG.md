# Changelog

All notable changes to OpenSpeech are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- macOS release packages for Apple Silicon (`aarch64-apple-darwin`) and Intel (`x86_64-apple-darwin`): `tar.gz` archives and ad-hoc signed `.app.zip` bundles.
- Release workflow builds Linux, Windows, and macOS independently (`fail-fast: false`) and publishes whichever platform artifacts succeeded.

## [0.1.0-beta.1] - 2026-12-26

First public beta. The crate version was previously `0.1.0` and labeled **Alpha 0.1.0** in the UI and packaging. This beta uses the numbered pre-release `0.1.0-beta.1` so later betas (`0.1.0-beta.2`, …) can ship before `0.1.0`.

### Added

- Desktop GUI (`openspeech`) and CLI (`openspeech-cli`) sharing one library crate.
- Online TTS via lazypy.ro (Streamlabs / Amazon Polly, Bing Neural, and other listed providers) plus direct Google Translate TTS.
- Offline Piper TTS models from Hugging Face, with a built-in catalog, Hub search, and model manager.
- Offline eSpeak NG synthesis, including optional embedded bundles.
- Audio playback, session history, volume/speed controls, and export to MP3, WAV, OGG, and Opus (ffmpeg when needed).
- Optional embedded ffmpeg bundle.
- Cross-platform logging and a log-folder shortcut in the GUI.
- GitHub Actions CI for `rustfmt`, Clippy, build, and tests on Linux, Windows, and macOS.
- `Cargo.lock` committed for reproducible application builds.

### Changed

- Package version set to `0.1.0-beta.1`.
- GUI status bar and Windows installer display strings updated from Alpha to Beta.
- Existing release workflow labels updated for the beta; tagging and publishing remain a separate release step.

## [0.1.0] - 2026-12-24

Internal alpha labeled **Alpha 0.1.0**. Not published as a GitHub Release from this repository history.
