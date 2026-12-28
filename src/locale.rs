//! Localizable terminal string catalog (`SPEC-TERM-001` FR-TERM-012/015,
//! `SPEC-DM-001` FR-DM-018 locale precedence).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    En,
    Ja,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalStrings {
    pub shell_failed: &'static str,
    pub command_failed: &'static str,
    pub spawn_failed: &'static str,
    pub clipboard_failed: &'static str,
}

const EN: TerminalStrings = TerminalStrings {
    shell_failed: "Could not start the login shell",
    command_failed: "Could not start command",
    spawn_failed: "Could not start terminal process",
    clipboard_failed: "Clipboard operation failed",
};

const JA: TerminalStrings = TerminalStrings {
    shell_failed: "ログインシェルを起動できませんでした",
    command_failed: "コマンドを起動できませんでした",
    spawn_failed: "ターミナルプロセスを起動できませんでした",
    clipboard_failed: "クリップボード操作に失敗しました",
};

impl TerminalStrings {
    pub fn for_locale(locale: Locale) -> Self {
        match locale {
            Locale::En => EN,
            Locale::Ja => JA,
        }
    }
}

pub fn locale_from_env_value(value: &str) -> Locale {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Locale::En;
    }
    let language = trimmed
        .split(['.', '@'])
        .next()
        .unwrap_or("")
        .split(['_', '-'])
        .next()
        .unwrap_or("");
    if language.eq_ignore_ascii_case("ja") {
        Locale::Ja
    } else {
        Locale::En
    }
}

pub fn resolve_locale(env: impl Fn(&str) -> Option<String>) -> Locale {
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Some(value) = env(key)
            && !value.is_empty()
        {
            return locale_from_env_value(&value);
        }
    }
    Locale::En
}

pub fn current_locale() -> Locale {
    resolve_locale(|key| std::env::var(key).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// REQ: FR-TERM-015 — en/ja catalogs are complete and locale precedence
    /// follows LC_ALL > LC_MESSAGES > LANG with English fallback.
    #[test]
    fn locale_precedence_and_catalogs() {
        let resolve = |pairs: &[(&str, &str)]| {
            let owned: Vec<(String, String)> = pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect();
            resolve_locale(|key| {
                owned
                    .iter()
                    .find(|(name, _)| name == key)
                    .map(|(_, value)| value.clone())
            })
        };
        assert_eq!(
            resolve(&[("LC_ALL", "ja_JP.UTF-8"), ("LANG", "C")]),
            Locale::Ja
        );
        assert_eq!(
            resolve(&[("LC_MESSAGES", "ja_JP"), ("LANG", "C")]),
            Locale::Ja
        );
        assert_eq!(resolve(&[("LANG", "ja_JP.UTF-8")]), Locale::Ja);
        assert_eq!(resolve(&[("LANG", "C")]), Locale::En);
        assert_eq!(resolve(&[("LANG", "fr_FR.UTF-8")]), Locale::En);
        assert_eq!(resolve(&[]), Locale::En);
        let en = TerminalStrings::for_locale(Locale::En);
        let ja = TerminalStrings::for_locale(Locale::Ja);
        for strings in [en, ja] {
            for value in [
                strings.shell_failed,
                strings.command_failed,
                strings.spawn_failed,
                strings.clipboard_failed,
            ] {
                assert!(!value.is_empty());
            }
        }
        assert_ne!(en.shell_failed, ja.shell_failed);
        assert_ne!(en.command_failed, ja.command_failed);
    }
}
