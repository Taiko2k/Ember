//! Message catalogs shared by native code and the sandboxed dashboard.

use std::borrow::Cow;
use std::sync::LazyLock;

pub use fluent_bundle::FluentArgs;
use fluent_bundle::{FluentResource, concurrent::FluentBundle};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Preference {
    #[default]
    System,
    En,
    Ja,
}

impl Preference {
    pub const ALL: [Self; 3] = [Self::System, Self::En, Self::Ja];

    pub fn label(self, language: Language) -> Cow<'static, str> {
        match self {
            Self::System => language.text("language-system"),
            Self::En => "English".into(),
            Self::Ja => "日本語".into(),
        }
    }

    pub fn resolve(self, system: Language) -> Language {
        match self {
            Self::System => system,
            Self::En => Language::En,
            Self::Ja => Language::Ja,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    En,
    Ja,
}

impl Language {
    pub fn text(self, id: &str) -> Cow<'static, str> {
        self.message(id, None)
    }

    pub fn message(self, id: &str, args: Option<&FluentArgs<'_>>) -> Cow<'static, str> {
        let bundle = match self {
            Self::En => &EN,
            Self::Ja => &JA,
        };
        lookup(bundle, id, args)
            .or_else(|| lookup(&EN, id, args))
            .unwrap_or_else(|| id.to_owned().into())
    }
}

static EN: LazyLock<FluentBundle<FluentResource>> = LazyLock::new(|| catalog("en", include_str!("../locales/en.ftl")));
static JA: LazyLock<FluentBundle<FluentResource>> = LazyLock::new(|| catalog("ja", include_str!("../locales/ja.ftl")));

fn catalog(tag: &str, source: &str) -> FluentBundle<FluentResource> {
    let mut bundle = FluentBundle::new_concurrent(vec![tag.parse().expect("valid catalog language")]);
    // Both UI languages are left-to-right. Keep invisible isolates out of simple labels.
    bundle.set_use_isolating(false);
    let resource = FluentResource::try_new(source.into()).expect("valid embedded Fluent catalog");
    bundle.add_resource(resource).expect("unique message IDs");
    bundle
}

fn lookup(bundle: &'static FluentBundle<FluentResource>, id: &str, args: Option<&FluentArgs<'_>>) -> Option<Cow<'static, str>> {
    let pattern = bundle.get_message(id)?.value()?;
    let mut errors = Vec::new();
    let value = bundle.format_pattern(pattern, args, &mut errors);
    errors.is_empty().then_some(value)
}

/// Resolve the native session's message locale. The guest receives the result through Settings.
pub fn system_language() -> Language {
    detect(|name| std::env::var(name).ok())
}

fn detect(mut read: impl FnMut(&str) -> Option<String>) -> Language {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(&mut read)
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| "C".into());
    let base = locale.split(['.', '@']).next().unwrap_or_default();
    if matches!(base, "C" | "POSIX") {
        return Language::En;
    }
    let languages = read("LANGUAGE").unwrap_or_default();
    languages.split(':').chain([locale.as_str()]).find_map(supported).unwrap_or_default()
}

fn supported(locale: &str) -> Option<Language> {
    let code = locale.split(['_', '-', '.', '@']).next()?.trim();
    if code.eq_ignore_ascii_case("ja") {
        Some(Language::Ja)
    } else if code.eq_ignore_ascii_case("en") {
        Some(Language::En)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiates_the_session_message_language() {
        let locale = |vars: &[(&str, &str)]| {
            detect(|key| vars.iter().find(|(k, _)| *k == key).map(|(_, v)| (*v).into()))
        };
        assert_eq!(locale(&[("LANG", "ja_JP.UTF-8")]), Language::Ja);
        assert_eq!(locale(&[("LANG", "ja-JP"), ("LC_MESSAGES", "en_NZ.UTF-8")]), Language::En);
        assert_eq!(locale(&[("LC_ALL", "ja_JP.UTF-8"), ("LC_MESSAGES", "en_US.UTF-8")]), Language::Ja);
        assert_eq!(locale(&[("LANG", "en_NZ.UTF-8"), ("LANGUAGE", "fr:ja:en")]), Language::Ja);
        assert_eq!(locale(&[("LANG", "en_NZ.UTF-8"), ("LC_ALL", "C.UTF-8"), ("LANGUAGE", "ja")]), Language::En);
        assert_eq!(locale(&[("LANG", "fr_FR.UTF-8")]), Language::En);
        assert_eq!(locale(&[]), Language::En);
        assert_eq!(Preference::En.resolve(Language::Ja), Language::En);
        assert_eq!(Preference::Ja.resolve(Language::En), Language::Ja);
    }

    #[test]
    fn a_missing_translation_uses_the_english_message() {
        assert_eq!(Language::Ja.text("rail-desktop"), Language::En.text("rail-desktop"));
        assert_eq!(Language::Ja.text("rail-settings"), "設定");
    }
}
