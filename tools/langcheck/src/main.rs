//! Fails when authored text contains non-Latin scripts.
//!
//! AGENTS.md requires every authored string in this repository to be English.
//! This check walks `git ls-files`, skips binaries, the licence text and the
//! localized artifacts allowed by the policy (`README.<tag>.md`,
//! `docs/<tag>/…`, where `<tag>` must be one of [`LOCALIZED_TAGS`]), and
//! reports characters from Cyrillic, Hebrew, Arabic, Devanagari, Thai, Kana,
//! CJK and Hangul ranges.
//!
//! A line carrying the marker `i18n-ignore` is skipped; use it only for data
//! that must stay byte-faithful (upstream payload fixtures).
//!
//! Run it with `make lang`; CI runs the same command.

use std::process::ExitCode;

struct ScriptRange {
    lo: char,
    hi: char,
    name: &'static str,
}

const RANGES: &[ScriptRange] = &[
    ScriptRange {
        lo: '\u{0400}',
        hi: '\u{04FF}',
        name: "Cyrillic",
    },
    ScriptRange {
        lo: '\u{0590}',
        hi: '\u{05FF}',
        name: "Hebrew",
    },
    ScriptRange {
        lo: '\u{0600}',
        hi: '\u{06FF}',
        name: "Arabic",
    },
    ScriptRange {
        lo: '\u{0900}',
        hi: '\u{097F}',
        name: "Devanagari",
    },
    ScriptRange {
        lo: '\u{0E00}',
        hi: '\u{0E7F}',
        name: "Thai",
    },
    ScriptRange {
        lo: '\u{3040}',
        hi: '\u{30FF}',
        name: "Kana",
    },
    ScriptRange {
        lo: '\u{3400}',
        hi: '\u{4DBF}',
        name: "CJK",
    },
    ScriptRange {
        lo: '\u{4E00}',
        hi: '\u{9FFF}',
        name: "CJK",
    },
    ScriptRange {
        lo: '\u{F900}',
        hi: '\u{FAFF}',
        name: "CJK",
    },
    ScriptRange {
        lo: '\u{AC00}',
        hi: '\u{D7AF}',
        name: "Hangul",
    },
];

const SKIP_FILES: &[&str] = &["LICENSE"];
const SKIP_SUFFIXES: &[&str] = &[".png", ".jpg", ".jpeg", ".gif", ".webp", ".ico", ".pdf"];

/// The only language tags that may name a localized artifact.
///
/// A path is not exempt just because its tag looks like a language tag: a new
/// `README.notes.md` or `docs/api/…` would otherwise be an unchecked place to
/// write non-English prose.
const LOCALIZED_TAGS: &[&str] = &["de", "es", "fr", "ja", "ko", "pt", "ru", "zh-CN", "zh-TW"];

fn main() -> ExitCode {
    let output = match std::process::Command::new("git")
        .args(["ls-files", "-z"])
        .output()
    {
        Ok(output) => output,
        Err(err) => {
            eprintln!("langcheck: cannot run git: {err}");
            return ExitCode::from(2);
        }
    };
    if !output.status.success() {
        eprintln!("langcheck: git ls-files failed");
        return ExitCode::from(2);
    }

    let mut violations = 0usize;
    for raw in output.stdout.split(|byte| *byte == 0) {
        if raw.is_empty() {
            continue;
        }
        let path = String::from_utf8_lossy(raw);
        if skip(&path) {
            continue;
        }
        let Ok(bytes) = std::fs::read(path.as_ref()) else {
            continue;
        };
        if bytes.contains(&0) {
            continue; // binary file
        }
        let text = String::from_utf8_lossy(&bytes);
        for (index, line) in text.lines().enumerate() {
            if line.contains("i18n-ignore") {
                continue;
            }
            if let Some((ch, name)) = first_foreign(line) {
                println!("{}:{}: {} character '{}'", path, index + 1, name, ch);
                violations += 1;
            }
        }
    }

    if violations > 0 {
        eprintln!(
            "langcheck: {violations} line(s) contain non-English text; see AGENTS.md §1 (English only)"
        );
        return ExitCode::FAILURE;
    }
    println!("langcheck: ok (English-only policy holds)");
    ExitCode::SUCCESS
}

fn first_foreign(line: &str) -> Option<(char, &'static str)> {
    for ch in line.chars() {
        for range in RANGES {
            if ch >= range.lo && ch <= range.hi {
                return Some((ch, range.name));
            }
        }
    }
    None
}

fn skip(path: &str) -> bool {
    if SKIP_FILES.contains(&path) {
        return true;
    }
    if SKIP_SUFFIXES.iter().any(|suffix| path.ends_with(suffix)) {
        return true;
    }
    // Allowed localized artifacts: README.<tag>.md and docs/<tag>/…
    // The README branch is root-only: the policy names nine top-level files,
    // so a nested `README.<tag>.md` must not become an unchecked folder.
    if !path.contains('/')
        && let Some(tag) = path
            .strip_prefix("README.")
            .and_then(|stem| stem.strip_suffix(".md"))
    {
        return LOCALIZED_TAGS.contains(&tag);
    }
    if let Some((dir, tail)) = path
        .strip_prefix("docs/")
        .and_then(|rest| rest.split_once('/'))
    {
        return LOCALIZED_TAGS.contains(&dir) && !tail.is_empty();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::skip;

    #[test]
    fn the_declared_localized_artifacts_are_exempt() {
        for path in [
            "README.de.md",
            "README.zh-CN.md",
            "docs/de/API.md",
            "docs/zh-TW/configuration.md",
        ] {
            assert!(skip(path), "{path} must be exempt");
        }
    }

    #[test]
    fn plausible_names_do_not_create_unchecked_folders() {
        for path in [
            "README.notes.md",
            "README.md",
            "docs/api/guide.md",
            "docs/internal/m0-verification.md",
            "docs/sub/README.de.md",
            "src/main.rs",
        ] {
            assert!(!skip(path), "{path} must be checked");
        }
    }
}
