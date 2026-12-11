use std::env;
use std::path::{Path, PathBuf};

fn main() {
    // Register custom cfg so `#[cfg(has_cef_sdk)]` compiles without `unexpected_cfgs` warnings.
    println!("cargo::rustc-check-cfg=cfg(has_cef_sdk)");

    let manifest_dir = match env::var("CARGO_MANIFEST_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => return,
    };

    let workspace_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .unwrap_or(&manifest_dir);

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let cef_platform = match target_os.as_str() {
        "windows" => "windows64",
        "macos" => "macosarm64",
        _ => return,
    };

    let cef_root = workspace_root.join("target").join("cef").join(cef_platform);
    println!("cargo::rerun-if-changed={}", cef_root.display());

    if !cef_root.is_dir() {
        return;
    }

    match target_os.as_str() {
        "windows" => configure_windows(&cef_root),
        "macos" => configure_macos(&cef_root),
        _ => {}
    }
}

fn configure_windows(cef_root: &Path) {
    if let Some(release_dir) = find_dir_containing(cef_root, "libcef.lib") {
        println!("cargo::rustc-cfg=has_cef_sdk");
        println!("cargo::rustc-link-search=native={}", release_dir.display());
        println!("cargo::rustc-link-lib=dylib=libcef");
    }
}

fn configure_macos(cef_root: &Path) {
    if let Some(framework_dir) = find_named_dir(cef_root, "Chromium Embedded Framework.framework") {
        if let Some(parent) = framework_dir.parent() {
            println!("cargo::rustc-cfg=has_cef_sdk");
            println!("cargo::rustc-link-search=framework={}", parent.display());
            println!("cargo::rustc-link-arg=-Wl,-rpath,@executable_path/../Frameworks");
        }
    }
}

fn find_dir_containing(root: &Path, filename: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && path.file_name().and_then(|n| n.to_str()) == Some(filename) {
            return path.parent().map(Path::to_path_buf);
        }
        if path.is_dir() {
            if let Some(found) = find_dir_containing(&path, filename) {
                return Some(found);
            }
        }
    }
    None
}

fn find_named_dir(root: &Path, target_name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().and_then(|n| n.to_str()) == Some(target_name) {
                return Some(path);
            }
            if let Some(found) = find_named_dir(&path, target_name) {
                return Some(found);
            }
        }
    }
    None
}
