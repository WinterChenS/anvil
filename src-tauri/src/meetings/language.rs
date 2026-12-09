//! Which language a transcription is asked for.
//!
//! The engine has three useful answers — Simplified Chinese, English, and "work
//! it out yourself" — and a fourth, `system`, which is not an answer at all but
//! a rule: follow the operating system's language, because someone whose Windows
//! is Chinese is overwhelmingly recording Chinese meetings.
//!
//! `auto` stays reachable as an explicit choice. It is not the default on
//! purpose: on this machine's measurements it costs an extra encode and answers
//! in Traditional characters on Mandarin audio (`docs/evidence/mt00-whisper-probe.md`).

use serde::Serialize;

/// The stored value meaning "use the language the operating system is in".
pub const SETTING_SYSTEM: &str = "system";

/// The value used before the user has chosen anything.
pub const DEFAULT: &str = SETTING_SYSTEM;

/// Every value the setting accepts.
pub const CHOICES: [&str; 4] = [SETTING_SYSTEM, "zh", "en", "auto"];

/// What the page needs to render the control.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LanguageSetting {
    /// What the user picked: `system`, `zh`, `en` or `auto`.
    pub setting: String,
    /// The language a job started now would be given: `zh`, `en` or `auto`.
    pub effective: String,
    /// What the operating system reports, before any choice is applied.
    pub system: String,
}

/// Normalise a stored or requested value.
///
/// Unknown input becomes `system` rather than an error: a stale page or a typo
/// should not leave the setting unusable.
#[must_use]
pub fn normalize(value: &str) -> &'static str {
    match value.trim().to_ascii_lowercase().as_str() {
        "zh" | "zh-cn" | "zh-hans" | "chinese" | "中文" => "zh",
        "en" | "en-us" | "english" | "英文" => "en",
        "auto" => "auto",
        _ => SETTING_SYSTEM,
    }
}

/// Turn the stored setting into the language a job is given.
///
/// `system` resolves to whatever the OS reports; anything else is already an
/// answer.
#[must_use]
pub fn resolve(setting: &str, system: &str) -> &'static str {
    let setting = normalize(setting);
    if setting == SETTING_SYSTEM {
        // `system` is a locale (`zh-CN`), not one of the engine's answers, so it
        // goes through the same reduction the machine's own locale does.
        language_of_locale(system)
    } else {
        setting
    }
}

/// The language this machine is in, as one of the engine's answers.
///
/// Only the first subtag matters: `zh-CN`, `zh-Hans-CN` and `zh-TW` are all
/// Chinese, and `en-GB` is English. Anything else returns `auto`, which lets the
/// engine decide instead of guessing for a language this build has no prompt
/// for.
#[must_use]
pub fn language_of_locale(locale: &str) -> &'static str {
    let primary = locale
        .trim()
        .split(['-', '_', '.', '@'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match primary.as_str() {
        "zh" => "zh",
        "en" => "en",
        _ => "auto",
    }
}

/// Read the operating system's locale.
#[must_use]
pub fn system_locale() -> String {
    #[cfg(windows)]
    {
        if let Some(locale) = windows_locale() {
            return locale;
        }
    }
    #[cfg(not(windows))]
    {
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(value) = std::env::var(key)
                && !value.trim().is_empty()
            {
                return value;
            }
        }
    }
    String::new()
}

/// The language this machine is in, already reduced to an engine answer.
#[must_use]
pub fn system_language() -> &'static str {
    language_of_locale(&system_locale())
}

#[cfg(windows)]
fn windows_locale() -> Option<String> {
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;

    // `LOCALE_NAME_MAX_LENGTH` is a `#define` in winnls.h, not an exported
    // symbol, so the value is spelled out here (85, terminators included).
    const LOCALE_NAME_MAX_LENGTH: usize = 85;
    let mut buffer = [0_u16; LOCALE_NAME_MAX_LENGTH];
    // SAFETY: the buffer is `LOCALE_NAME_MAX_LENGTH` wide, which is the maximum
    // the API writes including the terminator.
    let written = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), buffer.len() as i32) };
    if written <= 0 {
        return None;
    }
    let length = buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(written as usize);
    Some(String::from_utf16_lossy(&buffer[..length.min(buffer.len())]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chinese_windows_records_in_chinese() {
        // The point of `system`: no second setting to forget.
        assert_eq!(resolve("system", "zh-CN"), "zh");
        assert_eq!(resolve("system", "zh-Hans-CN"), "zh");
        assert_eq!(resolve("system", "en-US"), "en");
        assert_eq!(resolve("system", "en-GB"), "en");
    }

    #[test]
    fn an_explicit_choice_wins_over_the_system() {
        assert_eq!(resolve("en", "zh-CN"), "en");
        assert_eq!(resolve("zh", "en-US"), "zh");
        assert_eq!(resolve("auto", "zh-CN"), "auto");
    }

    #[test]
    fn a_language_this_build_has_no_prompt_for_lets_the_engine_decide() {
        assert_eq!(resolve("system", "de-DE"), "auto");
        assert_eq!(resolve("system", "ja-JP"), "auto");
        assert_eq!(resolve("system", ""), "auto");
        assert_eq!(language_of_locale("C"), "auto");
    }

    #[test]
    fn stored_values_are_normalised_and_unknown_ones_fall_back_to_the_system() {
        assert_eq!(normalize(" ZH "), "zh");
        assert_eq!(normalize("en-US"), "en");
        assert_eq!(normalize("auto"), "auto");
        assert_eq!(normalize("system"), SETTING_SYSTEM);
        assert_eq!(normalize("klingon"), SETTING_SYSTEM);
        assert_eq!(normalize(""), SETTING_SYSTEM);
        assert!(CHOICES.contains(&DEFAULT));
    }

    #[test]
    fn the_page_is_told_what_the_machine_says_and_what_it_will_be_given() {
        let setting = LanguageSetting {
            setting: SETTING_SYSTEM.to_string(),
            effective: resolve(SETTING_SYSTEM, "zh-CN").to_string(),
            system: "zh-CN".to_string(),
        };
        assert_eq!(setting.effective, "zh");
        // The wire shape the page reads.
        let json = serde_json::to_string(&setting).expect("serialize");
        assert!(json.contains("\"setting\":\"system\""), "{json}");
        assert!(json.contains("\"effective\":\"zh\""), "{json}");
        assert!(json.contains("\"system\":\"zh-CN\""), "{json}");
    }

    /// The machine this runs on has a real locale; the mapping is what matters.
    #[test]
    fn this_machine_reports_a_locale_this_build_can_use() {
        let locale = system_locale();
        let language = language_of_locale(&locale);
        assert!(
            ["zh", "en", "auto"].contains(&language),
            "locale {locale:?} mapped to {language}"
        );
    }
}
