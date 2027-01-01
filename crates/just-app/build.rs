//! Embed the Just Agent icon into the Windows executable.
//!
//! `gpui-platform-windows` loads the window / taskbar icon from the executable's icon
//! resource with id 1 at runtime, so embedding it here covers the exe, the taskbar and the
//! window in one step. No extra build dependency is used: the Windows SDK's `rc.exe`
//! compiles `assets/just-icon.ico` into a `.res` that is handed to the linker.
//!
//! When `rc.exe` is unavailable (for example a non-Windows host or a machine without the
//! Windows SDK) the build prints a warning and continues without the embedded resource;
//! the PNG/ICO assets and the in-app brand mark still work.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/just-icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let Some(out_dir) = std::env::var_os("OUT_DIR").map(PathBuf::from) else { return };
    let Some(manifest_dir) = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from) else {
        return;
    };
    let icon = manifest_dir.join("assets").join("just-icon.ico");
    if !icon.is_file() {
        println!("cargo:warning=assets/just-icon.ico is missing; executable icon skipped");
        return;
    }
    let Some(rc) = find_rc() else {
        println!(
            "cargo:warning=rc.exe (Windows SDK) not found; executable icon skipped (assets + in-app brand mark are unaffected)"
        );
        return;
    };
    let rc_file = out_dir.join("just-app-icon.rc");
    let res_file = out_dir.join("just-app-icon.res");
    let icon_for_rc = icon.to_string_lossy().replace('\\', "/");
    // Resource id 1 is what gpui-platform-windows loads for the window icon.
    let script = format!("1 ICON \"{icon_for_rc}\"\n");
    if let Err(err) = std::fs::write(&rc_file, script) {
        println!("cargo:warning=could not write icon resource script ({err}); executable icon skipped");
        return;
    }
    let _ = std::fs::remove_file(&res_file);
    match Command::new(&rc).arg("/nologo").arg("/fo").arg(&res_file).arg(&rc_file).status() {
        Ok(status) if status.success() && res_file.is_file() => {
            // .res files are accepted by link.exe as a normal linker input.
            println!("cargo:rustc-link-arg-bins={}", res_file.display());
        }
        Ok(status) => {
            println!("cargo:warning=rc.exe failed ({status}); executable icon skipped");
        }
        Err(err) => {
            println!("cargo:warning=could not run rc.exe ({err}); executable icon skipped");
        }
    }
}

/// Locate `rc.exe`: `RC_EXE` override, then `PATH`, then the newest Windows SDK install.
fn find_rc() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("RC_EXE") {
        let candidate = PathBuf::from(path);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for root in [
        Path::new("C:/Program Files (x86)/Windows Kits/10/bin"),
        Path::new("C:/Program Files/Windows Kits/10/bin"),
    ] {
        let Ok(entries) = std::fs::read_dir(root) else { continue };
        let mut versions: Vec<PathBuf> = entries.filter_map(|entry| entry.ok().map(|e| e.path())).collect();
        versions.sort();
        versions.reverse();
        for version in versions {
            let candidate = version.join("x64").join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}
