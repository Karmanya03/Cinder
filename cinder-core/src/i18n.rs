//! Minimal gettext `.po` localization loader shared by the CLI and GUI.
//!
//! UI strings use their English text as the gettext `msgid`. Translation files
//! live in `locales/<lang>.po`. Missing entries fall back to the English
//! source text, so a partial translation is always safe to ship.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const EMBEDDED_EN: &str = include_str!("../../locales/en.po");
const EMBEDDED_ES: &str = include_str!("../../locales/es.po");
const EMBEDDED_DE: &str = include_str!("../../locales/de.po");

/// Loaded translation table for one language.
#[derive(Debug, Clone, Default)]
pub struct Translator {
    lang: String,
    entries: HashMap<String, String>,
}

impl Translator {
    /// English-only translator with no external files.
    #[must_use]
    pub fn identity() -> Self {
        Self {
            lang: "en".into(),
            entries: HashMap::new(),
        }
    }

    /// Load translations from `locales_dir` for `lang`, using `en.po` as the
    /// base and `<lang>.po` as overrides.
    #[must_use]
    pub fn load(locales_dir: &Path, lang: &str) -> Self {
        let mut entries = parse_po(EMBEDDED_EN);
        if let Ok(text) = fs::read_to_string(locales_dir.join("en.po")) {
            entries.extend(parse_po(&text));
        }
        let normalized = lang.replace('-', "_");
        if normalized != "en" {
            entries.extend(embedded_translation(&normalized));
            let candidates = [
                format!("{normalized}.po"),
                format!("{}.po", normalized.split('_').next().unwrap_or(&normalized)),
            ];
            for candidate in candidates {
                if let Ok(text) = fs::read_to_string(locales_dir.join(&candidate)) {
                    entries.extend(parse_po(&text));
                    break;
                }
            }
        }
        Self {
            lang: normalized,
            entries,
        }
    }

    /// Built-in translations compiled into the binary, used when no locale
    /// directory is installed beside the executable.
    #[must_use]
    pub fn embedded(lang: &str) -> Self {
        let normalized = lang.replace('-', "_");
        let mut entries = parse_po(EMBEDDED_EN);
        entries.extend(embedded_translation(&normalized));
        Self {
            lang: normalized,
            entries,
        }
    }

    /// Load from the environment. `CINDER_LOCALE` selects the language and
    /// `CINDER_LOCALES_DIR` overrides the search directory.
    #[must_use]
    pub fn from_env() -> Self {
        let lang = std::env::var("CINDER_LOCALE")
            .or_else(|_| std::env::var("LC_ALL"))
            .or_else(|_| std::env::var("LC_MESSAGES"))
            .or_else(|_| std::env::var("LANG"))
            .unwrap_or_else(|_| "en".into());
        let lang = lang.split(['.', '@']).next().unwrap_or("en").to_string();
        let Some(dir) = find_locales_dir() else {
            return Self::embedded(&lang);
        };
        Self::load(&dir, &lang)
    }

    /// Selected language code.
    #[must_use]
    pub fn lang(&self) -> &str {
        &self.lang
    }

    /// Translate one English source string.
    #[must_use]
    pub fn tr<'a>(&'a self, msgid: &'a str) -> &'a str {
        self.entries
            .get(msgid)
            .map_or(msgid, std::string::String::as_str)
    }
}

fn embedded_translation(lang: &str) -> HashMap<String, String> {
    match lang.split('_').next().unwrap_or(lang) {
        "es" => parse_po(EMBEDDED_ES),
        "de" => parse_po(EMBEDDED_DE),
        _ => HashMap::new(),
    }
}

fn find_locales_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("CINDER_LOCALES_DIR") {
        let path = PathBuf::from(dir);
        if path.is_dir() {
            return Some(path);
        }
    }
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("locales"));
            if let Some(parent) = dir.parent() {
                candidates.push(parent.join("locales"));
                if let Some(grand) = parent.parent() {
                    candidates.push(grand.join("locales"));
                }
            }
        }
    }
    candidates.push(PathBuf::from("locales"));
    candidates.into_iter().find(|candidate| candidate.is_dir())
}

/// Parse a gettext `.po` file into a map. Supports comments, empty lines,
/// single-line and continued quoted strings, and common escapes.
#[must_use]
pub fn parse_po(text: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut current_id: Option<String> = None;
    let mut current_str = String::new();
    let mut field = 0u8; // 0 none, 1 msgid, 2 msgstr
    let mut flush = |id: &mut Option<String>, s: &mut String, field: u8| {
        if let Some(key) = id.take() {
            if field == 2 && !key.is_empty() {
                map.insert(key, std::mem::take(s));
            } else {
                s.clear();
            }
        }
    };
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("msgid ") {
            flush(&mut current_id, &mut current_str, field);
            current_id = Some(unquote(rest));
            current_str.clear();
            field = 1;
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            current_str = unquote(rest);
            field = 2;
        } else if line.starts_with('"') {
            current_str.push_str(&unquote(line));
        }
    }
    flush(&mut current_id, &mut current_str, field);
    map
}

fn unquote(input: &str) -> String {
    let trimmed = input.trim();
    let inner = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(trimmed);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') | None => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_po_entries() {
        let po = "# comment\nmsgid \"New\"\nmsgstr \"Nuevo\"\n\nmsgid \"Open\"\nmsgstr \"\"\n";
        let map = parse_po(po);
        assert_eq!(map.get("New").map(String::as_str), Some("Nuevo"));
        assert_eq!(map.get("Open").map(String::as_str), Some(""));
    }

    #[test]
    fn fallback_returns_source_string() {
        let tr = Translator::identity();
        assert_eq!(tr.tr("Extract"), "Extract");
    }

    #[test]
    fn embedded_spanish_translation_loads() {
        let tr = Translator::embedded("es");
        assert_eq!(tr.tr("Extract"), "Extraer");
        assert_eq!(tr.tr("Unknown key"), "Unknown key");
    }
}
