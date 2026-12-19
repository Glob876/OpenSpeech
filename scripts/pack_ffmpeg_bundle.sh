#!/usr/bin/env bash
set -euo pipefail

# Упаковывает готовый бинарник ffmpeg (и нужные библиотеки рядом, если есть)
# в архив vendor/ffmpeg/..., который build.rs автоматически встраивает в OpenSpeech.
#
# Использование:
#   ./scripts/pack_ffmpeg_bundle.sh <путь_к_файлу_или_папке_ffmpeg> [windows|linux|macos]
#
# Ожидаемый вход:
#   - Файл ffmpeg.exe (или ffmpeg), либо
#   - Папка, содержащая ffmpeg.exe (и опциональные *.dll) или bin/ffmpeg.exe.

if [[ $# -lt 1 ]]; then
    echo "Использование: $0 <путь_к_файлу_или_папке_ffmpeg> [windows|linux|macos]" >&2
    exit 1
fi

SOURCE_INPUT="$1"
TARGET_OS="${2:-windows}"

if [[ ! -e "$SOURCE_INPUT" ]]; then
    echo "Ошибка: путь не найден: $SOURCE_INPUT" >&2
    exit 1
fi

case "$TARGET_OS" in
    windows)
        BINARY_NAME="ffmpeg.exe"
        OUTPUT_ARCHIVE="vendor/ffmpeg/ffmpeg-windows-x86_64.tar.gz"
        ;;
    linux)
        BINARY_NAME="ffmpeg"
        OUTPUT_ARCHIVE="vendor/ffmpeg/ffmpeg-linux-x86_64.tar.gz"
        ;;
    macos)
        BINARY_NAME="ffmpeg"
        OUTPUT_ARCHIVE="vendor/ffmpeg/ffmpeg-macos-x86_64.tar.gz"
        ;;
    *)
        echo "Ошибка: поддерживаются только платформы windows, linux или macos" >&2
        exit 1
        ;;
esac

SOURCE_DIR=""
SOURCE_BIN=""

if [[ -f "$SOURCE_INPUT" ]]; then
    SOURCE_BIN="$SOURCE_INPUT"
    SOURCE_DIR="$(cd "$(dirname "$SOURCE_INPUT")" && pwd)"
elif [[ -d "$SOURCE_INPUT" ]]; then
    if [[ -f "$SOURCE_INPUT/$BINARY_NAME" ]]; then
        SOURCE_DIR="$(cd "$SOURCE_INPUT" && pwd)"
        SOURCE_BIN="$SOURCE_DIR/$BINARY_NAME"
    elif [[ -f "$SOURCE_INPUT/bin/$BINARY_NAME" ]]; then
        SOURCE_DIR="$(cd "$SOURCE_INPUT/bin" && pwd)"
        SOURCE_BIN="$SOURCE_DIR/$BINARY_NAME"
    else
        echo "Ошибка: не найден файл $BINARY_NAME ни в $SOURCE_INPUT, ни в $SOURCE_INPUT/bin" >&2
        exit 1
    fi
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
OUTPUT_PATH="$PROJECT_ROOT/$OUTPUT_ARCHIVE"
STAGE_DIR="$(mktemp -d)"

cleanup() {
    rm -rf "$STAGE_DIR"
}
trap cleanup EXIT

mkdir -p "$STAGE_DIR/ffmpeg"
mkdir -p "$(dirname "$OUTPUT_PATH")"

cp -a "$SOURCE_BIN" "$STAGE_DIR/ffmpeg/$BINARY_NAME"

if [[ "$TARGET_OS" == "windows" ]]; then
    shopt -s nullglob
    for dll_file in "$SOURCE_DIR"/*.dll; do
        cp -a "$dll_file" "$STAGE_DIR/ffmpeg/"
    done
    shopt -u nullglob
else
    chmod 755 "$STAGE_DIR/ffmpeg/$BINARY_NAME"
    if [[ "$TARGET_OS" == "linux" ]]; then
        shopt -s nullglob
        for so_file in "$SOURCE_DIR"/lib*.so*; do
            cp -a "$so_file" "$STAGE_DIR/ffmpeg/"
        done
        shopt -u nullglob
    fi
fi

tar -C "$STAGE_DIR/ffmpeg" -czf "$OUTPUT_PATH" .

ARCHIVE_SIZE="$(du -h "$OUTPUT_PATH" | awk '{print $1}')"
echo "Готово: $OUTPUT_PATH ($ARCHIVE_SIZE)"
echo "При следующей сборке cargo build/release бандл ffmpeg автоматически встроится в бинарник."
