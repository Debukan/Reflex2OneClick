use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Russian,
    Spanish,
    #[default]
    #[serde(other)]
    English,
}

impl Language {
    pub const ALL: [Self; 3] = [Self::English, Self::Russian, Self::Spanish];

    pub fn name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Russian => "Русский",
            Self::Spanish => "Español",
        }
    }

    pub fn decimal_comma(self) -> bool {
        matches!(self, Self::Russian | Self::Spanish)
    }
}

// Older settings stored only a boolean named "russian".
pub fn read_language<'de, D: Deserializer<'de>>(d: D) -> Result<Language, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Name(Language),
        Legacy(bool),
    }
    Ok(match Stored::deserialize(d)? {
        Stored::Name(lang) => lang,
        Stored::Legacy(true) => Language::Russian,
        Stored::Legacy(false) => Language::English,
    })
}

static SPANISH: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../assets/locales/es.json"))
        .expect("invalid Spanish catalog")
});

pub fn language(lang: Language) -> impl Fn(&'static str, &'static str) -> &'static str {
    move |en, ru| match lang {
        Language::English => en,
        Language::Russian => ru,
        Language::Spanish => SPANISH.get(en).map(String::as_str).unwrap_or(en),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::installer::Settings;

    #[test]
    fn language_defaults_to_english_and_migrates_existing_preferences() {
        assert_eq!(Settings::default().language, Language::English);
        let future: Settings =
            serde_json::from_str(r#"{"language":"unknown","latency":18}"#).unwrap();
        assert_eq!(future.language, Language::English);
        assert_eq!(future.latency, 18);
        for (old, expected) in [(false, Language::English), (true, Language::Russian)] {
            let settings: Settings = serde_json::from_value(serde_json::json!({
                "russian": old, "latency": 12, "compatibility": {"demo": "note"}
            }))
            .unwrap();
            assert_eq!(settings.language, expected);
            assert_eq!(settings.latency, 12);
            assert_eq!(settings.compatibility["demo"], "note");
        }
        for lang in Language::ALL {
            let settings = Settings {
                language: lang,
                ..Default::default()
            };
            let saved = serde_json::to_string(&settings).unwrap();
            assert_eq!(
                serde_json::from_str::<Settings>(&saved).unwrap().language,
                lang
            );
        }
    }

    #[test]
    fn spanish_labels_and_fallback() {
        let l = language(Language::Spanish);
        assert_eq!(l("Settings", "Настройки"), "Ajustes");
        assert_eq!(l("Untranslated", ""), "Untranslated");
        assert!(SPANISH.values().all(|text| !text.trim().is_empty()));
    }
}
