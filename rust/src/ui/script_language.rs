//! Native output language selection.
use std::io::{self, Write};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Language {
    ZhHant,
    ZhHans,
    En,
    Ru,
    Id,
    PtBr,
    Es,
    Ja,
}

impl Language {
    // Explicit settings include legacy numeric and SCRIPT_LANG spellings.
    // Requests from the UI have a separate strict allowlist below.
    pub(crate) fn explicit(value: &str) -> Option<Self> {
        Some(match value {
            "0" | "zh-Hant" | "zh-TW" | "TW" | "tw" => Self::ZhHant,
            "1" | "zh-Hans" | "zh-CN" | "CN" | "cn" => Self::ZhHans,
            "2" | "en" | "EN" => Self::En,
            "3" | "ru" | "RU" => Self::Ru,
            "id" | "ID" | "in" | "IN" => Self::Id,
            "pt-BR" | "pt_BR" | "pt" | "PT" => Self::PtBr,
            "es" | "ES" => Self::Es,
            "ja" | "JA" => Self::Ja,
            _ => return None,
        })
    }

    fn system(locale: &str) -> Option<Self> {
        let mut parts = locale.split(['-', '_']);
        let language = parts.next()?.to_ascii_lowercase();
        Some(match language.as_str() {
            "zh" => match parts
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "hant" | "tw" | "hk" | "mo" => Self::ZhHant,
                _ => Self::ZhHans,
            },
            "en" => Self::En,
            "ru" => Self::Ru,
            "id" | "in" => Self::Id,
            "pt" => Self::PtBr,
            "es" => Self::Es,
            "ja" => Self::Ja,
            _ => return None,
        })
    }

    fn code(self) -> &'static str {
        match self {
            Self::ZhHant => "TW",
            Self::ZhHans => "CN",
            Self::En => "EN",
            Self::Ru => "RU",
            Self::Id => "ID",
            Self::PtBr => "PT",
            Self::Es => "ES",
            Self::Ja => "JA",
        }
    }

    pub(crate) fn target(self) -> &'static str {
        match self {
            Self::ZhHant => "zh-TW",
            Self::ZhHans => "zh-CN",
            Self::En => "en",
            Self::Ru => "ru",
            Self::Id => "id",
            Self::PtBr => "pt-BR",
            Self::Es => "es",
            Self::Ja => "ja",
        }
    }

    pub(crate) fn ui(self) -> &'static str {
        match self {
            Self::ZhHant => "zh-Hant",
            Self::ZhHans => "zh-Hans",
            _ => self.target(),
        }
    }
}

// Only canonical UI preferences can be queued or written via HTTP.
pub(crate) fn valid_ui(value: &str) -> bool {
    value == "auto" || Language::explicit(value).is_some_and(|lang| lang.ui() == value)
}

pub(crate) fn selection<'a>(
    setting: &str,
    locale: &'a str,
) -> (&'static str, &'static str, &'a str, bool) {
    if let Some(lang) = Language::explicit(setting) {
        return (lang.code(), lang.target(), lang.target(), false);
    }
    let locale = locale.split(',').next().unwrap_or_default().trim();
    let auto = Language::system(locale);
    let lang = auto.unwrap_or(Language::En);
    // Follow-system English and unsupported languages keep the package
    // manager's original label locale, including the regional variant.
    let label = if lang != Language::En {
        lang.target()
    } else if locale.is_empty() || locale.chars().any(char::is_control) {
        "en-US"
    } else {
        locale
    };
    (lang.code(), lang.target(), label, auto.is_none())
}

fn execute(args: &[String]) -> io::Result<()> {
    match args {
        [op, setting, socket] if op == "locale" => {
            let locale = if Language::explicit(setting).is_some() {
                String::new()
            } else {
                crate::android_settings::locales(socket)
            };
            let (code, target, label, fallback) = selection(setting, &locale);
            writeln!(
                io::stdout().lock(),
                "{code}\t{target}\t{label}\t{}",
                u8::from(fallback)
            )
        }
        _ => Err(io::ErrorKind::InvalidInput.into()),
    }
}
pub(super) fn run(args: &[String]) -> i32 {
    match execute(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("SCRIPT_LANGUAGE_FAILED {e}");
            1
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn locale_preserves_labels() {
        assert_eq!(selection("", "zh-TW").0, "TW");
        assert_eq!(selection("", "zh-Hant-TW,en-US").0, "TW");
        assert_eq!(selection("", "zh-Hans-CN,zh-TW").0, "CN");
        assert_eq!(selection("", "en-GB,zh-TW").2, "en-GB");
        assert_eq!(selection("1", "zh-TW").0, "CN");
        assert_eq!(selection("0", "zh-CN").0, "TW");
        assert_eq!(selection("en", "zh-CN").0, "EN");
        assert_eq!(selection("", "zh_Hant_HK").1, "zh-TW");
        assert_eq!(selection("", "zh-SG").1, "zh-CN");
        assert_eq!(selection("", "fr-FR"), selection("auto", "fr-FR"));
        assert_eq!(selection("0", "fr-FR").0, "TW");
        assert_eq!(selection("1", "fr-FR").0, "CN");
        assert_eq!(selection("", "fr-FR").0, "EN");
        assert_eq!(selection("", "fr-FR").2, "fr-FR");
        assert_eq!(selection("", "").0, "EN");
        assert_eq!(selection("", "").2, "en-US");
    }

    #[test]
    fn locale_roundtrips_and_rejects_substring_matches() {
        for (input, code, tag) in [
            ("ru-RU", "RU", "ru"),
            ("in_ID", "ID", "id"),
            ("id-ID", "ID", "id"),
            ("pt_PT", "PT", "pt-BR"),
            ("PT-br", "PT", "pt-BR"),
            ("es-419", "ES", "es"),
            ("ja_JP", "JA", "ja"),
        ] {
            assert_eq!(selection("auto", input), (code, tag, tag, false));
            assert_eq!(selection(tag, "zh-CN"), (code, tag, tag, false));
            assert_eq!(selection(code, "en-US").1, tag);
            assert!(valid_ui(tag));
        }
        for unknown in ["india", "idle", "javascript", "ptfoo", "esp", "ruin"] {
            assert_eq!(selection("", unknown), ("EN", "en", unknown, true));
        }
        for invalid in ["", "es-MX", "PT", "in", "zh-TW", "ja\n", "AUTO"] {
            assert!(!valid_ui(invalid));
        }
    }
}
