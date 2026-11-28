//! Audit A / D8 regression guard: on Windows, every spawned process in the
//! GUI app must run without a visible console window. Spawn sites inside
//! `#[cfg(target_os = "windows")]` regions must either go through
//! `crate::utils::process::create_hidden_command` (which applies
//! CREATE_NO_WINDOW) or set `creation_flags` explicitly.
//!
//! This is a source-text scanner rather than a behavioural test so it also
//! covers code that only compiles on Windows hosts. It scans `src/` only
//! (not `tests/`, where no GUI process spawning belongs).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .expect("src dir readable")
        .map(|e| e.expect("dir entry readable").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Returns (start, end) line indexes (inclusive) of the items that a
/// `#[cfg(... target_os = "windows" ...)]` attribute applies to. Block
/// expressions (`#[cfg] { ... }`) and items (`#[cfg] fn/use/...`) are both
/// handled by brace/semicolon extent scanning.
fn windows_cfg_spans(lines: &[&str]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim_start();
        let is_cfg = line.starts_with("#[cfg(") && line.contains("target_os");
        let is_windows = is_cfg && line.contains("windows") && !line.contains("not(");
        if is_windows {
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim_start().starts_with("#[") {
                j += 1;
            }
            // Find the extent of the annotated item: a `;`-terminated one-liner
            // or a balanced brace block.
            let mut depth: i32 = 0;
            let mut started = false;
            let mut k = j;
            while k < lines.len() {
                for ch in lines[k].chars() {
                    match ch {
                        '{' => {
                            depth += 1;
                            started = true;
                        }
                        '}' => depth -= 1,
                        _ => {}
                    }
                }
                if started && depth <= 0 {
                    break;
                }
                if !started && lines[k].trim_end().ends_with(';') {
                    break;
                }
                k += 1;
            }
            spans.push((j, k));
            i = k + 1;
        } else {
            i += 1;
        }
    }
    spans
}

/// Spawn sites that bypass the no-console helper inside windows-cfg regions,
/// as `path -> violation lines`.
fn windows_console_violations() -> BTreeMap<String, Vec<usize>> {
    let mut files = Vec::new();
    rust_files(&src_dir(), &mut files);
    let mut violations = BTreeMap::new();
    for path in files {
        let source = std::fs::read_to_string(&path).expect("source readable");
        let lines: Vec<&str> = source.lines().collect();
        let mut bad = Vec::new();
        for (a, b) in windows_cfg_spans(&lines) {
            for n in a..=b.min(lines.len() - 1) {
                let line = lines[n];
                if !line.contains("Command::new(") || line.trim_start().starts_with("//") {
                    continue;
                }
                // Allowed when creation_flags (CREATE_NO_WINDOW) is set near
                // the spawn, or the spawn goes through create_hidden_command
                // (checked by the absence of a raw Command::new call).
                let lo = n.saturating_sub(12);
                let hi = (n + 12).min(lines.len() - 1);
                let flagged = lines[lo..=hi].iter().any(|l| l.contains("creation_flags"));
                if !flagged {
                    bad.push(n + 1);
                }
            }
        }
        if !bad.is_empty() {
            violations.insert(path.display().to_string(), bad);
        }
    }
    violations
}

#[test]
fn windows_spawns_use_the_no_console_helper() {
    let violations = windows_console_violations();
    assert!(
        violations.is_empty(),
        "D8: process spawns inside #[cfg(target_os = \"windows\")] regions must use \
         crate::utils::process::create_hidden_command or set creation_flags(CREATE_NO_WINDOW) \
         so no console window flashes; violations: {violations:?}"
    );
}
