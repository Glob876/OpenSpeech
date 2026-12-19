#!/usr/bin/env bash
set -euo pipefail

# Упаковывает готовый runtime eSpeak NG в архив vendor/espeak-ng/...,
# который build.rs автоматически встраивает в бинарник OpenSpeech.
#
# Использование:
#   ./scripts/pack_espeak_bundle.sh <путь_к_папке_espeak-ng> [windows|linux] [--slim]
#
# Ожидаемая структура входной папки:
#   Windows: espeak-ng.exe, libespeak-ng.dll (и/или другие нужные .dll), espeak-ng-data/
#   Linux:   espeak-ng, libespeak-ng.so*, espeak-ng-data/

if [[ $# -lt 1 ]]; then
    echo "Использование: $0 <путь_к_папке_espeak-ng> [windows|linux] [--slim]" >&2
    exit 1
fi

SOURCE_DIR="$1"
TARGET_OS="${2:-windows}"
SLIM_MODE="false"

if [[ "${3:-}" == "--slim" || "${2:-}" == "--slim" ]]; then
    SLIM_MODE="true"
    if [[ "${2:-}" == "--slim" ]]; then
        TARGET_OS="windows"
    fi
fi

if [[ ! -d "$SOURCE_DIR" ]]; then
    echo "Ошибка: папка не найдена: $SOURCE_DIR" >&2
    exit 1
fi

case "$TARGET_OS" in
    windows)
        BINARY_NAME="espeak-ng.exe"
        OUTPUT_ARCHIVE="vendor/espeak-ng/espeak-ng-windows-x86_64.tar.gz"
        ;;
    linux)
        BINARY_NAME="espeak-ng"
        OUTPUT_ARCHIVE="vendor/espeak-ng/espeak-ng-linux-x86_64.tar.gz"
        ;;
    *)
        echo "Ошибка: поддерживаются только платформы windows или linux" >&2
        exit 1
        ;;
esac

if [[ ! -f "$SOURCE_DIR/$BINARY_NAME" ]]; then
    echo "Ошибка: не найден файл $SOURCE_DIR/$BINARY_NAME" >&2
    exit 1
fi

if [[ ! -d "$SOURCE_DIR/espeak-ng-data" ]]; then
    echo "Ошибка: не найдена папка $SOURCE_DIR/espeak-ng-data" >&2
    exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
OUTPUT_PATH="$PROJECT_ROOT/$OUTPUT_ARCHIVE"
STAGE_DIR="$(mktemp -d)"

cleanup() {
    rm -rf "$STAGE_DIR"
}
trap cleanup EXIT

mkdir -p "$STAGE_DIR/espeak-ng"
mkdir -p "$(dirname "$OUTPUT_PATH")"

cp -a "$SOURCE_DIR/$BINARY_NAME" "$STAGE_DIR/espeak-ng/"

if [[ "$TARGET_OS" == "windows" ]]; then
    shopt -s nullglob
    for dll_file in "$SOURCE_DIR"/*.dll; do
        cp -a "$dll_file" "$STAGE_DIR/espeak-ng/"
    done
    shopt -u nullglob
else
    chmod 755 "$STAGE_DIR/espeak-ng/$BINARY_NAME"
    shopt -s nullglob
    for so_file in "$SOURCE_DIR"/libespeak-ng.so*; do
        cp -a "$so_file" "$STAGE_DIR/espeak-ng/"
    done
    shopt -u nullglob
fi

if [[ "$SLIM_MODE" == "true" ]]; then
    mkdir -p "$STAGE_DIR/espeak-ng/espeak-ng-data"
    for item in intonations phondata phondata-manifest phonindex phontab lang voices; do
        if [[ -e "$SOURCE_DIR/espeak-ng-data/$item" ]]; then
            cp -a "$SOURCE_DIR/espeak-ng-data/$item" "$STAGE_DIR/espeak-ng/espeak-ng-data/"
        fi
    done

    for dict_name in ru_dict en_dict uk_dict de_dict fr_dict es_dict it_dict pl_dict tr_dict ja_dict cmn_dict; do
        if [[ -f "$SOURCE_DIR/espeak-ng-data/$dict_name" ]]; then
            cp -a "$SOURCE_DIR/espeak-ng-data/$dict_name" "$STAGE_DIR/espeak-ng/espeak-ng-data/"
        fi
    done
else
    cp -a "$SOURCE_DIR/espeak-ng-data" "$STAGE_DIR/espeak-ng/"
fi

tar -C "$STAGE_DIR/espeak-ng" -czf "$OUTPUT_PATH" .

ARCHIVE_SIZE="$(du -h "$OUTPUT_PATH" | awk '{print $1}')"
echo "Готово: $OUTPUT_PATH ($ARCHIVE_SIZE)"
echo "При следующей сборке cargo build/release бандл автоматически встроится в бинарник."
