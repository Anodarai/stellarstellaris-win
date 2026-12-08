//! The setting files next to the DLL (`lexer.txt`, `databases.txt`, `profiler.txt`, ...), read as
//! `init.lua`'s `setting(file, default)` read them: the first line's first word (letters and
//! digits), or the default when the file is missing or the word empty, and its second word.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Sets the folder of the setting files (the DLL's folder); once.
pub fn set_dir(dir: &Path) {
    let _ = DIR.set(dir.to_path_buf());
}

/// The folder of the DLL (the setting files, `cache\`), if set.
pub fn dir() -> Option<&'static Path> {
    DIR.get().map(|p| p.as_path())
}

/// The first two words of a setting text.
pub fn parse(text: &str, default: &str) -> (String, Option<String>) {
    // the Lua pattern `^%s*(%w*)%s*(%w*)` on the first line: the second word follows the first
    // after spaces only
    let first_line = text.lines().next().unwrap_or("");
    let rest = first_line.trim_start();
    let word: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    let rest = rest[word.len()..].trim_start();
    let second: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    (
        if word.is_empty() { default.to_string() } else { word },
        if second.is_empty() { None } else { Some(second) },
    )
}

/// `setting("lexer.txt", "replace")`: (the first word or the default, the second word).
pub fn word(file: &str, default: &str) -> (String, Option<String>) {
    match dir().and_then(|d| std::fs::read_to_string(d.join(file)).ok()) {
        Some(text) => parse(&text, default),
        None => (default.to_string(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn words() {
        assert_eq!(parse("hook 8710\n", "off"), ("hook".into(), Some("8710".into())));
        assert_eq!(parse("  shadow", "replace"), ("shadow".into(), None));
        assert_eq!(parse("", "replace"), ("replace".into(), None));
        assert_eq!(parse("\nlua", "game"), ("game".into(), None));
    }
}
