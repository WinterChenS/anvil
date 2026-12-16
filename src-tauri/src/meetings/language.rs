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
    let text = value.trim().to_ascii_lowercase();
    match text.as_str() {
        "" | "system" => SETTING_SYSTEM,
        "auto" => "auto",
        "chinese" | "中文" => "zh",
        "english" | "英文" => "en",
        _ => {
            // Only the primary subtag matters, so a locale sent by a page
            // (`zh-CN`, `en-GB`, `zh-Hant-TW`) lands on the same answer as a bare code.
            match text.split(['-', '_', '.', '@']).next().unwrap_or_default() {
                "zh" => "zh",
                "en" => "en",
                _ => SETTING_SYSTEM,
            }
        }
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

/// Which Chinese script the system writes in.
///
/// The model was trained on both and answers in whichever it prefers, so a
/// Simplified meeting comes back with 個 and 這 in it. The rule is the reader's:
/// the transcript is written in the script the operating system is set to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Script {
    Simplified,
    Traditional,
}

/// The script this machine is configured for.
#[must_use]
pub fn system_script() -> Script {
    script_of_locale(&system_locale())
}

/// The script a locale asks for.
///
/// Both a script subtag (`zh-Hant-TW`, `zh-Hans-CN`) and a region-only locale
/// (`zh-TW`, `zh-CN`) have to work: Windows reports the latter, macOS usually
/// the former. Hong Kong, Macau and Taiwan are Traditional; everything else
/// Chinese, including a bare `zh`, is Simplified — that is what most installs
/// use and what this app's own copy is written in.
#[must_use]
pub fn script_of_locale(locale: &str) -> Script {
    for part in locale.trim().to_ascii_lowercase().split(['-', '_', '.', '@']) {
        match part {
            "hant" | "tw" | "hk" | "mo" => return Script::Traditional,
            "hans" | "cn" | "sg" | "my" => return Script::Simplified,
            _ => {}
        }
    }
    Script::Simplified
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
    #[cfg(target_os = "macos")]
    {
        if let Some(locale) = macos_locale() {
            return locale;
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // A dev run from a shell can say what it wants with the usual variables;
        // an installed app is not started from a shell at all.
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

/// macOS: read the user's locale from `NSLocale`.
///
/// Finder hands a `.app` none of the shell's `LANG` variables, so the
/// environment lookup above answers nothing on the machine the installer is for:
/// Settings showed an empty "system" language and every meeting was transcribed
/// as `auto`. This is the same gap `system_theme::system_dark` had.
///
/// `currentLocale.localeIdentifier` reports `zh_Hans_CN` — underscores, which
/// both `language_of_locale` and `script_of_locale` split on.
#[cfg(target_os = "macos")]
fn macos_locale() -> Option<String> {
    use objc2::rc::autoreleasepool;
    use objc2_foundation::NSLocale;

    autoreleasepool(|_| {
        let identifier = NSLocale::currentLocale().localeIdentifier().to_string();
        (!identifier.trim().is_empty()).then_some(identifier)
    })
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
        assert_eq!(normalize("en-GB"), "en");
        assert_eq!(normalize("zh-TW"), "zh");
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

    /// The script a locale asks for. Simplified is the common case, but a
    /// Traditional Windows must not be given Simplified text — the reader's
    /// system is the rule, not this build's own language.
    #[test]
    fn a_locale_decides_the_script() {
        for locale in ["zh-TW", "zh-HK", "zh-MO", "zh-Hant", "zh-Hant-TW"] {
            assert_eq!(
                script_of_locale(locale),
                Script::Traditional,
                "{locale} should be Traditional"
            );
        }
        for locale in ["zh-CN", "zh-SG", "zh-Hans", "zh", "", "en-US"] {
            assert_eq!(
                script_of_locale(locale),
                Script::Simplified,
                "{locale} should be Simplified"
            );
        }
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
