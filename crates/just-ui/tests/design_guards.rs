//! Source-level design guards for just-ui.
//!
//! These tests read the crate's own Rust sources and fail when a forbidden design
//! pattern comes back: gradient paints, or hard-coded type below the 12 px floor.

use std::fs;
use std::path::{Path, PathBuf};

fn rust_sources(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else { return out };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(rust_sources(&path));
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
    out.sort();
    out
}

/// Strip a trailing line comment and leading comment lines so documentation that
/// *describes* the ban does not count as a violation.
fn code_of(line: &str) -> &str {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") || trimmed.starts_with('*') || trimmed.starts_with("/*") {
        return "";
    }
    match line.find("//") {
        Some(index) => &line[..index],
        None => line,
    }
}

#[test]
fn just_ui_sources_contain_no_gradient_paint_calls() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = rust_sources(&src);
    assert!(!files.is_empty(), "expected just-ui sources under {}", src.display());
    let forbidden = [
        "linear_gradient",
        "radial_gradient",
        "linear_color_stop",
        "radial_color_stop",
        "linear_color_interpolation",
        "gradient_colors",
        "pattern_slash",
        "checkerboard",
    ];
    let mut violations = Vec::new();
    for file in &files {
        let text = fs::read_to_string(file).expect("read just-ui source");
        for (index, line) in text.lines().enumerate() {
            let code = code_of(line);
            for token in forbidden {
                if code.contains(token) {
                    violations.push(format!("{}:{}: {}", file.display(), index + 1, line.trim()));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "gradient paint calls are forbidden in just-ui:\n{}",
        violations.join("\n")
    );
}

#[test]
fn just_ui_sources_never_hard_code_type_below_twelve_pixels() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut violations = Vec::new();
    for file in rust_sources(&src) {
        let text = fs::read_to_string(&file).expect("read just-ui source");
        for (index, line) in text.lines().enumerate() {
            let code = code_of(line);
            let mut rest = code;
            while let Some(at) = rest.find("text_size(px(") {
                let after = &rest[at + "text_size(px(".len()..];
                let number: String = after.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
                if let Ok(value) = number.parse::<f32>() {
                    if value < 12.0 {
                        violations.push(format!("{}:{}: text_size(px({value}))", file.display(), index + 1));
                    }
                }
                rest = &after[number.len().min(after.len())..];
                if rest.is_empty() {
                    break;
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "hard-coded type below 12px is forbidden in just-ui:\n{}",
        violations.join("\n")
    );
}
