use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    configure_embedded_bundle(
        "espeak-ng",
        "espeak-ng",
        "OPENSPEECH_ESPEAK_BUNDLE",
        "has_embedded_espeak",
        "embedded_espeak_is_zip",
        "OPENSPEECH_EMBEDDED_ESPEAK_PATH",
        "OPENSPEECH_EMBEDDED_ESPEAK_ID",
    );

    configure_embedded_bundle(
        "ffmpeg",
        "ffmpeg",
        "OPENSPEECH_FFMPEG_BUNDLE",
        "has_embedded_ffmpeg",
        "embedded_ffmpeg_is_zip",
        "OPENSPEECH_EMBEDDED_FFMPEG_PATH",
        "OPENSPEECH_EMBEDDED_FFMPEG_ID",
    );
}

fn configure_embedded_bundle(
    bundle_prefix: &str,
    vendor_subdir: &str,
    env_override_name: &str,
    cfg_has_name: &str,
    cfg_is_zip_name: &str,
    env_path_name: &str,
    env_id_name: &str,
) {
    println!("cargo:rustc-check-cfg=cfg({cfg_has_name})");
    println!("cargo:rustc-check-cfg=cfg({cfg_is_zip_name})");
    println!("cargo:rerun-if-env-changed={env_override_name}");
    println!("cargo:rerun-if-changed=vendor/{vendor_subdir}");

    let Some(bundle_path) = resolve_bundle_path(bundle_prefix, vendor_subdir, env_override_name)
    else {
        return;
    };

    let Ok(bundle_bytes) = fs::read(&bundle_path) else {
        println!(
            "cargo:warning=Не удалось прочитать бандл {vendor_subdir}: {}",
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

    println!("cargo:rustc-cfg={cfg_has_name}");
    if is_zip {
        println!("cargo:rustc-cfg={cfg_is_zip_name}");
    }
    println!(
        "cargo:rustc-env={env_path_name}={}",
        canonical_path.display()
    );
    println!("cargo:rustc-env={env_id_name}={bundle_id}");
    println!("cargo:rerun-if-changed={}", canonical_path.display());
}

fn resolve_bundle_path(
    bundle_prefix: &str,
    vendor_subdir: &str,
    env_override_name: &str,
) -> Option<PathBuf> {
    if let Ok(explicit_path) = env::var(env_override_name) {
        let trimmed = explicit_path.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.is_file() {
                return Some(candidate);
            }
            println!(
                "cargo:warning={env_override_name} указывает на отсутствующий файл: {}",
                candidate.display()
            );
        }
    }

    let manifest_dir = env::var("CARGO_MANIFEST_DIR").ok()?;
    let vendor_dir = Path::new(&manifest_dir).join("vendor").join(vendor_subdir);
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    let candidates: Vec<PathBuf> = match target_os.as_str() {
        "windows" => vec![
            vendor_dir.join(format!("{bundle_prefix}-windows-{target_arch}.tar.gz")),
            vendor_dir.join(format!("{bundle_prefix}-windows-{target_arch}.zip")),
            vendor_dir.join(format!("{bundle_prefix}-windows.tar.gz")),
            vendor_dir.join(format!("{bundle_prefix}-windows.zip")),
        ],
        "linux" => vec![
            vendor_dir.join(format!("{bundle_prefix}-linux-{target_arch}.tar.gz")),
            vendor_dir.join(format!("{bundle_prefix}-linux.tar.gz")),
        ],
        "macos" => vec![
            vendor_dir.join(format!("{bundle_prefix}-macos-{target_arch}.tar.gz")),
            vendor_dir.join(format!("{bundle_prefix}-macos.tar.gz")),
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
