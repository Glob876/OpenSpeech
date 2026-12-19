use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_embedded_espeak)");
    println!("cargo:rustc-check-cfg=cfg(embedded_espeak_is_zip)");
    println!("cargo:rerun-if-env-changed=OPENSPEECH_ESPEAK_BUNDLE");
    println!("cargo:rerun-if-changed=vendor/espeak-ng");

    let Some(bundle_path) = resolve_bundle_path() else {
        return;
    };

    let Ok(bundle_bytes) = fs::read(&bundle_path) else {
        println!(
            "cargo:warning=Не удалось прочитать бандл espeak-ng: {}",
            bundle_path.display()
        );
        return;
    };

    let bundle_id = compute_fnv1a_64_hex(&bundle_bytes);
    let canonical_path = fs::canonicalize(&bundle_path).unwrap_or(bundle_path);
    let is_zip = canonical_path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));

    println!("cargo:rustc-cfg=has_embedded_espeak");
    if is_zip {
        println!("cargo:rustc-cfg=embedded_espeak_is_zip");
    }
    println!(
        "cargo:rustc-env=OPENSPEECH_EMBEDDED_ESPEAK_PATH={}",
        canonical_path.display()
    );
    println!("cargo:rustc-env=OPENSPEECH_EMBEDDED_ESPEAK_ID={bundle_id}");
    println!("cargo:rerun-if-changed={}", canonical_path.display());
}

fn resolve_bundle_path() -> Option<PathBuf> {
    if let Ok(explicit_path) = env::var("OPENSPEECH_ESPEAK_BUNDLE") {
        let trimmed = explicit_path.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.is_file() {
                return Some(candidate);
            }
            println!(
                "cargo:warning=OPENSPEECH_ESPEAK_BUNDLE указывает на отсутствующий файл: {}",
                candidate.display()
            );
        }
    }

    let manifest_dir = env::var("CARGO_MANIFEST_DIR").ok()?;
    let vendor_dir = Path::new(&manifest_dir).join("vendor").join("espeak-ng");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    let candidates: Vec<PathBuf> = match target_os.as_str() {
        "windows" => vec![
            vendor_dir.join(format!("espeak-ng-windows-{target_arch}.tar.gz")),
            vendor_dir.join(format!("espeak-ng-windows-{target_arch}.zip")),
            vendor_dir.join("espeak-ng-windows.tar.gz"),
            vendor_dir.join("espeak-ng-windows.zip"),
        ],
        "linux" => vec![
            vendor_dir.join(format!("espeak-ng-linux-{target_arch}.tar.gz")),
            vendor_dir.join("espeak-ng-linux.tar.gz"),
        ],
        _ => Vec::new(),
    };

    for candidate in candidates {
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

fn compute_fnv1a_64_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x00000100000001b3);
    }
    format!("{hash:016x}")
}
