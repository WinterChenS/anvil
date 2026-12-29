//! TinyASR language packs and shared assets: pinned download, gzip extraction
//! and manifest-verified storage.
//!
//! The compressed size and SHA-256 of every pack come from
//! `docs/evidence/tinyasr-hf-model-index.tsv` (the Hugging Face LFS oid of the
//! `.gz` file). The runtime only accepts the decompressed file, so an install
//! verifies the archive first, extracts it to a staging file and records the
//! runtime size and SHA-256 in `manifest.json`. `verify` then checks the file
//! on disk against that manifest, which pins both the archive and what it
//! produced.
//!
//! Each language pack lives in its own directory under
//! `<data_root>/models/tinyasr/<pack-id>/`; the three shared assets (Silero
//! VAD, TinyLID, TinyPAR) live once under `<data_root>/models/tinyasr/shared/`
//! and are kept when a pack is deleted because every other pack uses them.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};

use super::language;
use super::model::codes;
use super::transcription::{self, ModelStatus};
use super::{Error, Result};

/// License shown for every TinyASR pack.
pub const LICENSE: &str = "GPL-3.0-or-later (tinyasr)";

/// The pack used when the locale matches nothing in the table.
pub const DEFAULT_PACK_ID: &str = "tinyasr-en-es-it-pt";

/// The language used with the fallback pack.
pub const DEFAULT_LANGUAGE: &str = "en";

/// One downloadable TinyASR language pack.
///
/// `languages` are the language codes the engine may be asked for with this
/// pack (`zh` carries both script variants); `locale_primary` are the locale
/// prefixes that select it when the user follows the operating system.
#[derive(Debug, Clone, Copy)]
pub struct TinyAsrPackSpec {
    pub id: &'static str,
    pub file: &'static str,
    pub runtime_file: &'static str,
    pub label: &'static str,
    pub compressed_bytes: u64,
    pub compressed_sha256: &'static str,
    pub languages: &'static [&'static str],
    pub locale_primary: &'static [&'static str],
}

/// One shared runtime asset fetched alongside any language pack.
#[derive(Debug, Clone, Copy)]
pub struct TinyAsrAssetSpec {
    pub id: &'static str,
    pub file: &'static str,
    pub runtime_file: &'static str,
    pub compressed_bytes: u64,
    pub compressed_sha256: &'static str,
}

/// The 38 language packs published by `TelegramMessenger/TinyASR`.
pub const PACKS: &[TinyAsrPackSpec] = &[
    TinyAsrPackSpec {
        id: "tinyasr-am",
        file: "am.tzf.gz",
        runtime_file: "am.tzf",
        label: "TinyASR Amharic",
        compressed_bytes: 36_730_123,
        compressed_sha256: "51a75b6df8bdc1b1d220015c5a9849499dfe63b8e1c59b7e9d4fa5777f6bb827",
        languages: &["am"],
        locale_primary: &["am"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-ar",
        file: "ar.tzf.gz",
        runtime_file: "ar.tzf",
        label: "TinyASR Arabic",
        compressed_bytes: 31_288_180,
        compressed_sha256: "ab77dcb6a17fd2b4b0d0ecf1534f6b1147ab28dbabcd6e5a4c4340bdd5eeb4e3",
        languages: &["ar"],
        locale_primary: &["ar"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-be",
        file: "be.tzf.gz",
        runtime_file: "be.tzf",
        label: "TinyASR Belarusian",
        compressed_bytes: 36_771_925,
        compressed_sha256: "550c75a2e67f7d9a8f9a294a30d174ea3d4e6823035ce7905581f034c406f744",
        languages: &["be"],
        locale_primary: &["be"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-bg-sr-hr-bs-sl-mk",
        file: "bg-sr-hr-bs-sl-mk.tzf.gz",
        runtime_file: "bg-sr-hr-bs-sl-mk.tzf",
        label: "TinyASR Bulgarian, Serbian, Croatian, Bosnian, Slovenian, Macedonian",
        compressed_bytes: 36_792_910,
        compressed_sha256: "5a0818f88129b4ca15a6e5684901329a056661d9b8b8025d69ac8bb242d9d189",
        languages: &["bg", "sr", "hr", "bs", "sl", "mk"],
        locale_primary: &["bg", "sr", "hr", "bs", "sl", "mk"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-bn",
        file: "bn.tzf.gz",
        runtime_file: "bn.tzf",
        label: "TinyASR Bengali",
        compressed_bytes: 35_834_382,
        compressed_sha256: "acf676cdf33b97072f83224a5af7af105f1a4d86d7e448b6a4afc5d387cba791",
        languages: &["bn"],
        locale_primary: &["bn"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-el",
        file: "el.tzf.gz",
        runtime_file: "el.tzf",
        label: "TinyASR Greek",
        compressed_bytes: 35_845_004,
        compressed_sha256: "d3f8672c1908d2bcc34c92ee33b32ea89deea0c0e94559b923d5b4a7f3cc2361",
        languages: &["el"],
        locale_primary: &["el"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-en-es-it-pt",
        file: "en-es-it-pt.tzf.gz",
        runtime_file: "en-es-it-pt.tzf",
        label: "TinyASR English, Spanish, Italian, Portuguese",
        compressed_bytes: 32_201_841,
        compressed_sha256: "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20",
        languages: &["en", "es", "it", "pt"],
        locale_primary: &["en", "es", "it", "pt"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-en-fa",
        file: "en-fa.tzf.gz",
        runtime_file: "en-fa.tzf",
        label: "TinyASR English, Persian",
        compressed_bytes: 30_111_631,
        compressed_sha256: "026ec5da9f9eede7619f2c18e1fe2766a389dd6368f998572d2edc7cb9e36411",
        languages: &["en", "fa"],
        // `en` prefers en-es-it-pt and `fa` has its own pack; this pack is
        // reachable by explicit selection only.
        locale_primary: &[],
    },
    TinyAsrPackSpec {
        id: "tinyasr-en-km",
        file: "en-km.tzf.gz",
        runtime_file: "en-km.tzf",
        label: "TinyASR English, Khmer",
        compressed_bytes: 30_127_841,
        compressed_sha256: "3c967ecf85208ef859f8610084df306b844f01a82f072aeda1413f960774d590",
        languages: &["en", "km"],
        locale_primary: &["km"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-en-ru-uk",
        file: "en-ru-uk.tzf.gz",
        runtime_file: "en-ru-uk.tzf",
        label: "TinyASR English, Russian, Ukrainian",
        compressed_bytes: 33_400_935,
        compressed_sha256: "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53",
        languages: &["en", "ru", "uk"],
        locale_primary: &["ru", "uk"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-fa",
        file: "fa.tzf.gz",
        runtime_file: "fa.tzf",
        label: "TinyASR Persian",
        compressed_bytes: 35_815_690,
        compressed_sha256: "88dce8f9af55e337f325834222808017fe5764a35e5a8ac52375b4779808e71f",
        languages: &["fa"],
        locale_primary: &["fa"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-fr-de",
        file: "fr-de.tzf.gz",
        runtime_file: "fr-de.tzf",
        label: "TinyASR French, German",
        compressed_bytes: 32_274_593,
        compressed_sha256: "bad824503ae2250abab9004e36e863746e540209e01200a2294314e185a6b226",
        languages: &["fr", "de"],
        locale_primary: &["fr", "de"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-gu-bn-pa-si-or-as",
        file: "gu-bn-pa-si-or-as.tzf.gz",
        runtime_file: "gu-bn-pa-si-or-as.tzf",
        label: "TinyASR Gujarati, Bengali, Punjabi, Sinhala, Odia, Assamese",
        compressed_bytes: 38_290_793,
        compressed_sha256: "5199fb8981ed019731d7baa1b078043607814b9c10ee76f0ef741a4583d9c83d",
        languages: &["gu", "bn", "pa", "si", "or", "as"],
        // Urdu `bn` has its own pack, which takes precedence.
        locale_primary: &["gu", "pa", "si", "or", "as"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-he",
        file: "he.tzf.gz",
        runtime_file: "he.tzf",
        label: "TinyASR Hebrew",
        compressed_bytes: 37_799_563,
        compressed_sha256: "dcda824d137c690816796803af6dfccaab82beb3a1d9387e446803b12aa2d365",
        languages: &["he"],
        locale_primary: &["he"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-hi-mr-ur",
        file: "hi-mr-ur.tzf.gz",
        runtime_file: "hi-mr-ur.tzf",
        label: "TinyASR Hindi, Marathi, Urdu",
        compressed_bytes: 31_845_582,
        compressed_sha256: "e3e961db0dfb0fc7508b70015280a1e7aae97d5a458840ca08b7d475e59a94ed",
        languages: &["hi", "mr", "ur"],
        locale_primary: &["hi", "mr", "ur"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-hu-fi-et",
        file: "hu-fi-et.tzf.gz",
        runtime_file: "hu-fi-et.tzf",
        label: "TinyASR Hungarian, Finnish, Estonian",
        compressed_bytes: 37_774_766,
        compressed_sha256: "1a9748a89206e1dd0d34111d36e9c26e6ce81118da9258287601adcaaebca353",
        languages: &["hu", "fi", "et"],
        locale_primary: &["hu", "fi", "et"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-id-ms",
        file: "id-ms.tzf.gz",
        runtime_file: "id-ms.tzf",
        label: "TinyASR Indonesian, Malay",
        compressed_bytes: 31_307_736,
        compressed_sha256: "5f4dc3a9a59b4ffbac3dfcef3cbd487c1859cb3967f38c1400e7a85230ae7eac",
        languages: &["id", "ms"],
        locale_primary: &["id", "ms"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-ja",
        file: "ja.tzf.gz",
        runtime_file: "ja.tzf",
        label: "TinyASR Japanese",
        compressed_bytes: 38_764_152,
        compressed_sha256: "a45ae9ceefd835f445129186d305162ee40a2c7603b2c8bd762e4a51cbb303d7",
        languages: &["ja"],
        locale_primary: &["ja"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-ka-hy",
        file: "ka-hy.tzf.gz",
        runtime_file: "ka-hy.tzf",
        label: "TinyASR Georgian, Armenian",
        compressed_bytes: 36_813_389,
        compressed_sha256: "28977ea8f4dae34968e1bc8f717dc8c34773fdbad97e5991c4fa369e22e5d73b",
        languages: &["ka", "hy"],
        locale_primary: &["ka", "hy"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-kk-ky",
        file: "kk-ky.tzf.gz",
        runtime_file: "kk-ky.tzf",
        label: "TinyASR Kazakh, Kyrgyz",
        compressed_bytes: 37_766_858,
        compressed_sha256: "9af0bc3bb49824d7c5e02a9f81118b19d5d8984af75479a8ab18e8e0ccc7bd12",
        languages: &["kk", "ky"],
        locale_primary: &["kk", "ky"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-ko",
        file: "ko.tzf.gz",
        runtime_file: "ko.tzf",
        label: "TinyASR Korean",
        compressed_bytes: 37_771_646,
        compressed_sha256: "90628502ceb88b0d06f7d47a0d01f2a2c5be7ff5df940050c8a58837396a24f0",
        languages: &["ko"],
        locale_primary: &["ko"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-ku",
        file: "ku.tzf.gz",
        runtime_file: "ku.tzf",
        label: "TinyASR Kurdish",
        compressed_bytes: 36_787_158,
        compressed_sha256: "142e1985f19571e75761fecd7d40d27d67f6c21090e4245cdebbb28205b08ae8",
        languages: &["ku"],
        locale_primary: &["ku"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-lt-lv",
        file: "lt-lv.tzf.gz",
        runtime_file: "lt-lv.tzf",
        label: "TinyASR Lithuanian, Latvian",
        compressed_bytes: 36_807_639,
        compressed_sha256: "908d833e27a77289c20ff114b9567e45836d33eb7b79af037df649906b7d6991",
        languages: &["lt", "lv"],
        locale_primary: &["lt", "lv"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-mn",
        file: "mn.tzf.gz",
        runtime_file: "mn.tzf",
        label: "TinyASR Mongolian",
        compressed_bytes: 36_715_471,
        compressed_sha256: "4ad0c074a4996f2e7de27a96504b5967fb53dc218b1c701c7c7b34d87f50f295",
        languages: &["mn"],
        locale_primary: &["mn"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-my",
        file: "my.tzf.gz",
        runtime_file: "my.tzf",
        label: "TinyASR Burmese",
        compressed_bytes: 35_838_550,
        compressed_sha256: "d0deec7b8c745e5f66424c3b98e745d300b0c5f881372a040216dfcbdffda7ce",
        languages: &["my"],
        locale_primary: &["my"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-nl-sv-no-da-is-af",
        file: "nl-sv-no-da-is-af.tzf.gz",
        runtime_file: "nl-sv-no-da-is-af.tzf",
        label: "TinyASR Dutch, Swedish, Norwegian, Danish, Icelandic, Afrikaans",
        compressed_bytes: 38_278_216,
        compressed_sha256: "f3953e13b986071c11fc333ae6d9ca973fc0a67e9364fb5203e4ac7082e8d234",
        languages: &["nl", "sv", "no", "da", "is", "af"],
        locale_primary: &["nl", "sv", "no", "nb", "nn", "da", "is", "af"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-pl-cs-sk",
        file: "pl-cs-sk.tzf.gz",
        runtime_file: "pl-cs-sk.tzf",
        label: "TinyASR Polish, Czech, Slovak",
        compressed_bytes: 31_813_763,
        compressed_sha256: "66ecf9a7b787e9dc77e8b1eb56357e38f309101ea8c531825b34961f8da891fd",
        languages: &["pl", "cs", "sk"],
        locale_primary: &["pl", "cs", "sk"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-ro-sq",
        file: "ro-sq.tzf.gz",
        runtime_file: "ro-sq.tzf",
        label: "TinyASR Romanian, Albanian",
        compressed_bytes: 36_809_390,
        compressed_sha256: "3ded1e7a2330cf38ebabbf1521d90f91ab6f3c32fbf01be009910fc190546d91",
        languages: &["ro", "sq"],
        locale_primary: &["ro", "sq"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-ta-te-kn-ml",
        file: "ta-te-kn-ml.tzf.gz",
        runtime_file: "ta-te-kn-ml.tzf",
        label: "TinyASR Tamil, Telugu, Kannada, Malayalam",
        compressed_bytes: 38_749_394,
        compressed_sha256: "650a602c38c3472f0edc7aed79419fa059dc1b8887dc2e49e2333503add04853",
        languages: &["ta", "te", "kn", "ml"],
        locale_primary: &["ta", "te", "kn", "ml"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-tg",
        file: "tg.tzf.gz",
        runtime_file: "tg.tzf",
        label: "TinyASR Tajik",
        compressed_bytes: 36_742_394,
        compressed_sha256: "362f72d70df36b7c7dfeb78b440165d2c3035468dcb39eed0997aa371ebe2f69",
        languages: &["tg"],
        locale_primary: &["tg"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-th-lo",
        file: "th-lo.tzf.gz",
        runtime_file: "th-lo.tzf",
        label: "TinyASR Thai, Lao",
        compressed_bytes: 36_804_870,
        compressed_sha256: "0293cfe94a3a344c308365e348570427d6436f7bcc737da961d69eedc4c2b7d8",
        languages: &["th", "lo"],
        locale_primary: &["th", "lo"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-tk",
        file: "tk.tzf.gz",
        runtime_file: "tk.tzf",
        label: "TinyASR Turkmen",
        compressed_bytes: 36_778_359,
        compressed_sha256: "17c8a03f92f6a80f3d20536fea81b685b8fe801f7b2226c767cf0f27fb27c967",
        languages: &["tk"],
        locale_primary: &["tk"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-tr-az",
        file: "tr-az.tzf.gz",
        runtime_file: "tr-az.tzf",
        label: "TinyASR Turkish, Azerbaijani",
        compressed_bytes: 31_313_496,
        compressed_sha256: "8c24de3262e4615cb0734a32be7ebf9e48eaddf60d9a9bfd4f95d16bb0691a78",
        languages: &["tr", "az"],
        locale_primary: &["tr", "az"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-tt-ba",
        file: "tt-ba.tzf.gz",
        runtime_file: "tt-ba.tzf",
        label: "TinyASR Tatar, Bashkir",
        compressed_bytes: 37_754_681,
        compressed_sha256: "3417ec872ce7cd9fff0935534a01d788d05b66d5c3e1b6c84f2b46d020442052",
        languages: &["tt", "ba"],
        locale_primary: &["tt", "ba"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-uz",
        file: "uz.tzf.gz",
        runtime_file: "uz.tzf",
        label: "TinyASR Uzbek",
        compressed_bytes: 34_192_838,
        compressed_sha256: "28593eb4d94907077162a508c3953913e25ee1ae7e1c49888812e86e4a955546",
        languages: &["uz"],
        locale_primary: &["uz"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-vi",
        file: "vi.tzf.gz",
        runtime_file: "vi.tzf",
        label: "TinyASR Vietnamese",
        compressed_bytes: 36_794_068,
        compressed_sha256: "57435cb0ccc03aabd571b15fe550dcb5474f7abc75d4e7f541aaa7d5cf6d25fe",
        languages: &["vi"],
        locale_primary: &["vi"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-yue",
        file: "yue.tzf.gz",
        runtime_file: "yue.tzf",
        label: "TinyASR Cantonese",
        compressed_bytes: 39_728_127,
        compressed_sha256: "8e7cce5aed5c546930259bb7f0eb5073b72194c2a403775b5b30e00c32fec29e",
        languages: &["yue"],
        locale_primary: &["yue"],
    },
    TinyAsrPackSpec {
        id: "tinyasr-zh",
        file: "zh.tzf.gz",
        runtime_file: "zh.tzf",
        label: "TinyASR Chinese (Simplified & Traditional)",
        compressed_bytes: 37_248_428,
        compressed_sha256: "533cd1ccf30fc6f4e0308dfa81f80f0323bacc51a927c1850a24e7a8e176bb59",
        languages: &["zh-Hans", "zh-Hant"],
        locale_primary: &["zh"],
    },
];

/// The shared assets every language pack needs at runtime.
pub const SHARED_ASSETS: &[TinyAsrAssetSpec] = &[
    TinyAsrAssetSpec {
        id: "tinyasr-silero-vad",
        file: "silero_vad.onnx.gz",
        runtime_file: "silero_vad.onnx",
        compressed_bytes: 1_936_861,
        compressed_sha256: "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13",
    },
    TinyAsrAssetSpec {
        id: "tinyasr-tinylid",
        file: "tinylid.bin.gz",
        runtime_file: "tinylid.bin",
        compressed_bytes: 3_877_996,
        compressed_sha256: "40237963d6012b31ac8a62a3efe887f0a1a1a07ed6dd99bf0b3e48b739029876",
    },
    TinyAsrAssetSpec {
        id: "tinyasr-tinypar",
        file: "tinypar.tpar.gz",
        runtime_file: "tinypar.tpar",
        compressed_bytes: 714_826,
        compressed_sha256: "cc84c450dd4e4fd84932e09f1e4154cced22ce2026a2e949d26ceeca072a4d50",
    },
];

/// One language pack to recognise with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TinyAsrPlan {
    pub pack_id: &'static str,
    pub language: &'static str,
    pub detect: bool,
}

#[must_use]
pub fn pack_spec(id: &str) -> Option<&'static TinyAsrPackSpec> {
    PACKS.iter().find(|spec| spec.id == id)
}

fn primary_subtag(locale: &str) -> String {
    locale
        .trim()
        .split(['-', '_', '.', '@'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// The pack a locale selects; anything unknown falls back to English.
#[must_use]
pub fn pack_for_locale(locale: &str) -> &'static TinyAsrPackSpec {
    let primary = primary_subtag(locale);
    if !primary.is_empty()
        && let Some(spec) = PACKS
            .iter()
            .find(|spec| spec.locale_primary.contains(&primary.as_str()))
    {
        return spec;
    }
    PACKS
        .iter()
        .find(|spec| spec.id == DEFAULT_PACK_ID)
        .expect("the fallback English pack is in PACKS")
}

/// The language a locale asks the engine for.
///
/// Chinese carries its script in the code (`zh-Hans` / `zh-Hant`) because the
/// engine's Chinese pack has no separate Simplified/Traditional selector; other
/// locales keep the primary code when the pack supports it.
#[must_use]
pub fn language_for_locale(locale: &str) -> &'static str {
    let primary = primary_subtag(locale);
    if primary == "zh" {
        return match language::script_of_locale(locale) {
            language::Script::Traditional => "zh-Hant",
            language::Script::Simplified => "zh-Hans",
        };
    }
    let pack = pack_for_locale(locale);
    let canonical = match primary.as_str() {
        "nb" | "nn" => "no",
        other => other,
    };
    pack.languages
        .iter()
        .find(|code| **code == canonical)
        .copied()
        .or_else(|| pack.languages.first().copied())
        .unwrap_or(DEFAULT_LANGUAGE)
}

/// The model id the settings page selects for a locale, e.g. `tinyasr-zh`.
#[must_use]
pub fn pack_id_for_locale(locale: &str) -> String {
    pack_for_locale(locale).id.to_owned()
}

fn zh_pack() -> &'static TinyAsrPackSpec {
    pack_spec("tinyasr-zh").expect("the Chinese pack is in PACKS")
}

fn en_pack() -> &'static TinyAsrPackSpec {
    pack_spec(DEFAULT_PACK_ID).expect("the fallback English pack is in PACKS")
}

fn zh_language(locale: &str) -> &'static str {
    match language::script_of_locale(locale) {
        language::Script::Traditional => "zh-Hant",
        language::Script::Simplified => "zh-Hans",
    }
}

/// Turn the stored language setting into a concrete TinyASR pack and language.
///
/// `system` follows the locale, `zh`/`en` pin the pack, and `auto` starts from
/// the locale's pack and asks `tinylid` to detect the spoken language inside
/// that pack's language list (the engine falls back to `language`).
#[must_use]
pub fn plan_for_setting(setting: &str, locale: &str) -> TinyAsrPlan {
    match language::normalize(setting) {
        "zh" => TinyAsrPlan {
            pack_id: zh_pack().id,
            language: zh_language(locale),
            detect: false,
        },
        "en" => TinyAsrPlan {
            pack_id: en_pack().id,
            language: "en",
            detect: false,
        },
        "auto" => TinyAsrPlan {
            pack_id: pack_for_locale(locale).id,
            language: language_for_locale(locale),
            detect: true,
        },
        _ => TinyAsrPlan {
            pack_id: pack_for_locale(locale).id,
            language: language_for_locale(locale),
            detect: false,
        },
    }
}

/// Download locations in fallback order: Hugging Face first, then the
/// community mirrors. The pinned SHA-256 is checked after every download, so a
/// mirror cannot serve different bytes as a "success".
fn mirror_urls(file: &str) -> Vec<String> {
    const BASES: [&str; 3] = [
        "https://huggingface.co",
        "https://hf-mirror.com",
        "https://hf-mirror.net",
    ];
    BASES
        .iter()
        .map(|base| format!("{base}/TelegramMessenger/TinyASR/resolve/main/models/{file}"))
        .collect()
}

/// One installed file's pinned identity, stored next to the runtime file.
///
/// The compressed constants tie the manifest to the pack spec; the runtime
/// fields pin what that archive decompressed to, so verification needs no
/// network and no second decompression.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct ManifestFile {
    id: String,
    file: String,
    compressed_bytes: u64,
    compressed_sha256: String,
    runtime_file: String,
    runtime_bytes: u64,
    runtime_sha256: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SharedManifest {
    assets: Vec<ManifestFile>,
}

fn file_len(path: &Path) -> u64 {
    fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

fn shared_asset_fast_ok(dir: &Path, spec: &TinyAsrAssetSpec) -> bool {
    let Ok(bytes) = fs::read(dir.join("manifest.json")) else {
        return false;
    };
    let Ok(manifest) = serde_json::from_slice::<SharedManifest>(&bytes) else {
        return false;
    };
    manifest
        .assets
        .iter()
        .find(|asset| asset.id == spec.id)
        .map(|record| {
            manifest_matches(
                record,
                spec.id,
                spec.file,
                spec.compressed_bytes,
                spec.compressed_sha256,
                spec.runtime_file,
            ) && exists_with_len(&dir.join(spec.runtime_file), record.runtime_bytes)
        })
        .unwrap_or(false)
}

fn exists_with_len(path: &Path, expected: u64) -> bool {
    fs::metadata(path)
        .map(|meta| meta.len() == expected)
        .unwrap_or(false)
}

fn manifest_matches(
    manifest: &ManifestFile,
    id: &str,
    file: &str,
    compressed_bytes: u64,
    compressed_sha256: &str,
    runtime_file: &str,
) -> bool {
    manifest.id == id
        && manifest.file == file
        && manifest.compressed_bytes == compressed_bytes
        && manifest
            .compressed_sha256
            .eq_ignore_ascii_case(compressed_sha256)
        && manifest.runtime_file == runtime_file
}

fn read_manifest(path: &Path, what: &str) -> Result<ManifestFile> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(Error::conflict(
                codes::MODEL_MISSING,
                format!("{what} is not installed"),
            ));
        }
        Err(error) => return Err(Error::Io(error)),
    };
    serde_json::from_slice(&bytes).map_err(|error| {
        Error::conflict(
            codes::MODEL_INVALID,
            format!("{what} manifest is unreadable: {error}"),
        )
    })
}

fn read_shared_manifest(dir: &Path) -> Result<SharedManifest> {
    let path = dir.join("manifest.json");
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(Error::conflict(
                codes::MODEL_MISSING,
                "the TinyASR shared assets are not installed",
            ));
        }
        Err(error) => return Err(Error::Io(error)),
    };
    serde_json::from_slice(&bytes).map_err(|error| {
        Error::conflict(
            codes::MODEL_INVALID,
            format!("the TinyASR shared manifest is unreadable: {error}"),
        )
    })
}

fn verify_runtime_file(
    path: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
    what: &str,
) -> Result<()> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(Error::conflict(
                codes::MODEL_MISSING,
                format!("{what} is not installed"),
            ));
        }
        Err(error) => return Err(Error::Io(error)),
    };
    if meta.len() != expected_bytes {
        return Err(Error::conflict(
            codes::MODEL_INVALID,
            format!("{what} is {} bytes, expected {expected_bytes}", meta.len()),
        ));
    }
    let actual = transcription::sha256_file(path)?;
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(Error::conflict(
            codes::MODEL_INVALID,
            format!("{what} hash {actual} does not match the manifest"),
        ));
    }
    Ok(())
}

fn verify_shared_asset(dir: &Path, spec: &TinyAsrAssetSpec) -> Result<()> {
    let manifest = read_shared_manifest(dir)?;
    let record = manifest
        .assets
        .iter()
        .find(|asset| asset.id == spec.id)
        .ok_or_else(|| {
            Error::conflict(
                codes::MODEL_MISSING,
                format!(
                    "the TinyASR shared asset {} is not installed",
                    spec.runtime_file
                ),
            )
        })?;
    if !manifest_matches(
        record,
        spec.id,
        spec.file,
        spec.compressed_bytes,
        spec.compressed_sha256,
        spec.runtime_file,
    ) {
        return Err(Error::conflict(
            codes::MODEL_INVALID,
            format!("the TinyASR shared manifest does not match {}", spec.file),
        ));
    }
    verify_runtime_file(
        &dir.join(spec.runtime_file),
        record.runtime_bytes,
        &record.runtime_sha256,
        &format!("the TinyASR shared asset {}", spec.runtime_file),
    )
}

fn verify_compressed(
    path: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
    what: &str,
) -> Result<()> {
    let got = file_len(path);
    if got != expected_bytes {
        return Err(Error::conflict(
            codes::MODEL_DOWNLOAD,
            format!("{what} stopped at {got} of {expected_bytes} bytes"),
        ));
    }
    let actual = transcription::sha256_file(path)?;
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        // A full-size wrong archive cannot become right by resuming: drop it so
        // the next attempt starts a clean download.
        let _ = fs::remove_file(path);
        return Err(Error::conflict(
            codes::MODEL_INVALID,
            format!("{what} did not match the pinned SHA-256"),
        ));
    }
    Ok(())
}

/// Stream a gzip archive into `staging`, returning the runtime size and hash.
fn decompress_gzip_to(compressed: &Path, staging: &Path) -> Result<(u64, String)> {
    let input = File::open(compressed)?;
    let mut decoder = GzDecoder::new(io::BufReader::new(input));
    let mut output = File::create(staging)?;
    if let Err(error) = io::copy(&mut decoder, &mut output) {
        drop(output);
        let _ = fs::remove_file(staging);
        return Err(Error::conflict(
            codes::MODEL_INVALID,
            format!("the downloaded archive could not be decompressed: {error}"),
        ));
    }
    output.flush()?;
    drop(output);
    let bytes = fs::metadata(staging)?.len();
    let sha256 = transcription::sha256_file(staging)?;
    Ok((bytes, sha256))
}

fn publish_file(staging: &Path, dest: &Path) -> Result<()> {
    match fs::remove_file(dest) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(Error::Io(error)),
    }
    fs::rename(staging, dest)?;
    Ok(())
}

fn write_manifest_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|error| {
        Error::conflict(
            codes::MODEL_INVALID,
            format!("manifest could not be encoded: {error}"),
        )
    })?;
    let staging = path.with_file_name(format!(
        "{}.staging",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("manifest.json")
    ));
    fs::write(&staging, bytes)?;
    publish_file(&staging, path)
}

fn ensure_dir(dir: &Path) -> Result<()> {
    if !dir.exists() {
        anvil_paths::validate_writable_path(dir, true)?;
    }
    Ok(())
}

/// The TinyASR store for one language pack.
#[derive(Debug, Clone)]
pub struct TinyAsrStore {
    root: PathBuf,
    spec: &'static TinyAsrPackSpec,
}

/// The plan's longer name for a store scoped to one language pack.
pub type TinyAsrPackStore = TinyAsrStore;

impl TinyAsrStore {
    #[must_use]
    pub fn new(data_root: &Path, spec: &'static TinyAsrPackSpec) -> Self {
        Self {
            root: data_root.join("models").join("tinyasr"),
            spec,
        }
    }

    #[must_use]
    pub fn for_id(data_root: &Path, id: &str) -> Option<Self> {
        pack_spec(id).map(|spec| Self::new(data_root, spec))
    }

    #[must_use]
    pub fn id(&self) -> &'static str {
        self.spec.id
    }

    #[must_use]
    pub fn spec(&self) -> &'static TinyAsrPackSpec {
        self.spec
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn dir(&self) -> PathBuf {
        self.root.join(self.spec.id)
    }

    #[must_use]
    pub fn runtime_path(&self) -> PathBuf {
        self.dir().join(self.spec.runtime_file)
    }

    /// The decompressed `.tzf` the engine loads (alias named in the plan).
    #[must_use]
    pub fn pack_tzf(&self) -> PathBuf {
        self.runtime_path()
    }

    #[must_use]
    pub fn partial(&self) -> PathBuf {
        self.dir().join(format!("{}.partial", self.spec.file))
    }

    #[must_use]
    pub fn manifest_path(&self) -> PathBuf {
        self.dir().join("manifest.json")
    }

    #[must_use]
    pub fn shared_dir(&self) -> PathBuf {
        self.root.join("shared")
    }

    fn shared_asset_path(&self, file: &str) -> PathBuf {
        let spec = SHARED_ASSETS
            .iter()
            .find(|asset| asset.file == file)
            .expect("the shared asset is in SHARED_ASSETS");
        self.shared_dir().join(spec.runtime_file)
    }

    #[must_use]
    pub fn shared_vad(&self) -> PathBuf {
        self.shared_asset_path("silero_vad.onnx.gz")
    }

    #[must_use]
    pub fn shared_tinylid(&self) -> PathBuf {
        self.shared_asset_path("tinylid.bin.gz")
    }

    #[must_use]
    pub fn shared_tinypar(&self) -> PathBuf {
        self.shared_asset_path("tinypar.tpar.gz")
    }

    /// Compressed bytes a full install downloads: the pack plus all three
    /// shared assets.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.spec.compressed_bytes
            + SHARED_ASSETS
                .iter()
                .map(|asset| asset.compressed_bytes)
                .sum::<u64>()
    }

    /// Bytes on disk measured in download units. A verified runtime file
    /// counts as its compressed archive size, not its decompressed size:
    /// otherwise the extracted 50 MB pack would read as more than the 44 MB
    /// total while the shared assets are still downloading, leaving the UI
    /// progress bar stuck at 100% before the install is finished.
    #[must_use]
    pub fn bytes_on_disk(&self) -> u64 {
        let shared = self.shared_dir();
        let mut total = file_len(&self.partial());
        if self.pack_fast_ok() {
            total += self.spec.compressed_bytes;
        }
        // Shared assets are counted only once this pack has bytes of its own.
        // Otherwise every other language pack would report the installed
        // shared directory as its own progress and look "partially downloaded"
        // in the settings page.
        if total > 0 {
            for asset in SHARED_ASSETS {
                total += file_len(&shared.join(format!("{}.partial", asset.file)));
                if shared_asset_fast_ok(&shared, asset) {
                    total += asset.compressed_bytes;
                }
            }
        }
        total
    }

    /// Fast installed check: manifests match the pinned specs and every runtime
    /// file has the size the manifest recorded. Hashing is left to `verify`.
    fn pack_fast_ok(&self) -> bool {
        let Ok(bytes) = fs::read(self.manifest_path()) else {
            return false;
        };
        let Ok(manifest) = serde_json::from_slice::<ManifestFile>(&bytes) else {
            return false;
        };
        manifest_matches(
            &manifest,
            self.spec.id,
            self.spec.file,
            self.spec.compressed_bytes,
            self.spec.compressed_sha256,
            self.spec.runtime_file,
        ) && exists_with_len(&self.runtime_path(), manifest.runtime_bytes)
    }

    fn shared_fast_ok(&self) -> bool {
        let dir = self.shared_dir();
        SHARED_ASSETS
            .iter()
            .all(|spec| shared_asset_fast_ok(&dir, spec))
    }

    #[must_use]
    pub fn status(&self) -> ModelStatus {
        let recommended = self.spec.id == pack_for_locale(&language::system_locale()).id;
        ModelStatus {
            id: self.spec.id.to_owned(),
            file: self.spec.file.to_owned(),
            label: self.spec.label.to_owned(),
            license: LICENSE.to_owned(),
            bytes: self.bytes(),
            bytes_on_disk: self.bytes_on_disk(),
            installed: self.pack_fast_ok() && self.shared_fast_ok(),
            downloading: false,
            error: None,
            bundled: false,
            engine: "tinyasr".to_string(),
            recommended,
        }
    }

    /// Where the engine loads the pack from, when the pack and every shared
    /// asset are present with the recorded sizes.
    #[must_use]
    pub fn resolved(&self) -> Option<PathBuf> {
        if self.pack_fast_ok() && self.shared_fast_ok() {
            Some(self.runtime_path())
        } else {
            None
        }
    }

    fn verify_pack(&self) -> Result<()> {
        let manifest = read_manifest(&self.manifest_path(), "the TinyASR language pack")?;
        if !manifest_matches(
            &manifest,
            self.spec.id,
            self.spec.file,
            self.spec.compressed_bytes,
            self.spec.compressed_sha256,
            self.spec.runtime_file,
        ) {
            return Err(Error::conflict(
                codes::MODEL_INVALID,
                format!("the TinyASR manifest does not match {}", self.spec.file),
            ));
        }
        verify_runtime_file(
            &self.runtime_path(),
            manifest.runtime_bytes,
            &manifest.runtime_sha256,
            "the TinyASR language pack",
        )
    }

    /// Full verification of the pack and every shared asset against their
    /// manifests. Missing files report `MODEL_MISSING`, tampered or truncated
    /// content reports `MODEL_INVALID`.
    pub fn verify(&self) -> Result<()> {
        self.verify_pack()?;
        for asset in SHARED_ASSETS {
            verify_shared_asset(&self.shared_dir(), asset)?;
        }
        Ok(())
    }

    /// Download or resume the compressed archive, verify it, decompress it to
    /// staging, record the runtime manifest and publish atomically. Shared
    /// assets are handled the same way and kept across pack deletions.
    pub fn install(
        &self,
        cancel: &AtomicBool,
        mut on_progress: impl FnMut(u64, u64),
    ) -> Result<()> {
        let total = self.bytes();
        let mut done = 0u64;

        if self.verify_pack().is_ok() {
            done += self.spec.compressed_bytes;
            on_progress(done, total);
        } else {
            self.install_pack(cancel, &mut on_progress, &mut done, total)?;
        }

        for asset in SHARED_ASSETS {
            if verify_shared_asset(&self.shared_dir(), asset).is_ok() {
                done += asset.compressed_bytes;
                on_progress(done, total);
            } else {
                self.install_shared_asset(asset, cancel, &mut on_progress, &mut done, total)?;
            }
        }

        on_progress(total, total);
        self.verify()
    }

    fn download_if_needed(
        &self,
        partial: &Path,
        file: &str,
        compressed_bytes: u64,
        cancel: &AtomicBool,
        on_progress: &mut impl FnMut(u64, u64),
        done: u64,
        total: u64,
    ) -> Result<()> {
        let mut offset = file_len(partial);
        if offset > compressed_bytes {
            let _ = fs::remove_file(partial);
            offset = 0;
        }
        if offset < compressed_bytes {
            let urls = mirror_urls(file);
            transcription::download_into(
                partial,
                offset,
                compressed_bytes,
                &urls,
                cancel,
                &mut |current, _expected| {
                    on_progress(done + current.min(compressed_bytes), total);
                },
            )?;
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::conflict(codes::CANCELED, "model download cancelled"));
        }
        Ok(())
    }

    fn install_pack(
        &self,
        cancel: &AtomicBool,
        on_progress: &mut impl FnMut(u64, u64),
        done: &mut u64,
        total: u64,
    ) -> Result<()> {
        let dir = self.dir();
        ensure_dir(&dir)?;
        let partial = self.partial();
        self.download_if_needed(
            &partial,
            self.spec.file,
            self.spec.compressed_bytes,
            cancel,
            on_progress,
            *done,
            total,
        )?;
        verify_compressed(
            &partial,
            self.spec.compressed_bytes,
            self.spec.compressed_sha256,
            "the TinyASR language pack",
        )?;

        let staging = dir.join(format!("{}.staging", self.spec.runtime_file));
        let (runtime_bytes, runtime_sha256) = match decompress_gzip_to(&partial, &staging) {
            Ok(value) => value,
            Err(error) => {
                let _ = fs::remove_file(&partial);
                let _ = fs::remove_file(&staging);
                return Err(error);
            }
        };
        if cancel.load(Ordering::Relaxed) {
            let _ = fs::remove_file(&staging);
            return Err(Error::conflict(codes::CANCELED, "model download cancelled"));
        }
        let manifest = ManifestFile {
            id: self.spec.id.to_owned(),
            file: self.spec.file.to_owned(),
            compressed_bytes: self.spec.compressed_bytes,
            compressed_sha256: self.spec.compressed_sha256.to_owned(),
            runtime_file: self.spec.runtime_file.to_owned(),
            runtime_bytes,
            runtime_sha256,
        };
        publish_file(&staging, &self.runtime_path())?;
        write_manifest_atomic(&self.manifest_path(), &manifest)?;
        let _ = fs::remove_file(&partial);
        *done += self.spec.compressed_bytes;
        on_progress(*done, total);
        Ok(())
    }

    fn install_shared_asset(
        &self,
        asset: &'static TinyAsrAssetSpec,
        cancel: &AtomicBool,
        on_progress: &mut impl FnMut(u64, u64),
        done: &mut u64,
        total: u64,
    ) -> Result<()> {
        let dir = self.shared_dir();
        ensure_dir(&dir)?;
        let partial = dir.join(format!("{}.partial", asset.file));
        self.download_if_needed(
            &partial,
            asset.file,
            asset.compressed_bytes,
            cancel,
            on_progress,
            *done,
            total,
        )?;
        verify_compressed(
            &partial,
            asset.compressed_bytes,
            asset.compressed_sha256,
            "a TinyASR shared asset",
        )?;

        let staging = dir.join(format!("{}.staging", asset.runtime_file));
        let (runtime_bytes, runtime_sha256) = match decompress_gzip_to(&partial, &staging) {
            Ok(value) => value,
            Err(error) => {
                let _ = fs::remove_file(&partial);
                let _ = fs::remove_file(&staging);
                return Err(error);
            }
        };
        if cancel.load(Ordering::Relaxed) {
            let _ = fs::remove_file(&staging);
            return Err(Error::conflict(codes::CANCELED, "model download cancelled"));
        }
        let record = ManifestFile {
            id: asset.id.to_owned(),
            file: asset.file.to_owned(),
            compressed_bytes: asset.compressed_bytes,
            compressed_sha256: asset.compressed_sha256.to_owned(),
            runtime_file: asset.runtime_file.to_owned(),
            runtime_bytes,
            runtime_sha256,
        };
        publish_file(&staging, &dir.join(asset.runtime_file))?;
        let manifest_path = dir.join("manifest.json");
        let mut manifest = fs::read(&manifest_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<SharedManifest>(&bytes).ok())
            .unwrap_or_default();
        manifest.assets.retain(|existing| existing.id != record.id);
        manifest.assets.push(record);
        write_manifest_atomic(&manifest_path, &manifest)?;
        let _ = fs::remove_file(&partial);
        *done += asset.compressed_bytes;
        on_progress(*done, total);
        Ok(())
    }

    /// Remove this language pack's directory. Shared assets stay because other
    /// packs use them.
    pub fn delete(&self) -> Result<()> {
        match fs::remove_dir_all(self.dir()) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::Io(error)),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "anvil-tinyasr-model-{tag}-{}-{}",
            std::process::id(),
            super::super::model::new_id()
        ));
        fs::create_dir_all(&root).expect("temp root");
        root
    }

    fn gzip_bytes(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).expect("gzip write");
        encoder.finish().expect("gzip finish")
    }

    /// Writes a pack directory and a shared directory with valid manifests for
    /// fake runtime bytes, so verify/status can be tested without downloads.
    fn write_fake_installation(root: &Path, spec: &'static TinyAsrPackSpec) -> TinyAsrStore {
        let store = TinyAsrStore::new(root, spec);
        let dir = store.dir();
        fs::create_dir_all(&dir).expect("pack dir");
        let runtime_bytes = format!("runtime-{}", spec.id).into_bytes();
        fs::write(store.runtime_path(), &runtime_bytes).expect("runtime");
        let manifest = ManifestFile {
            id: spec.id.to_owned(),
            file: spec.file.to_owned(),
            compressed_bytes: spec.compressed_bytes,
            compressed_sha256: spec.compressed_sha256.to_owned(),
            runtime_file: spec.runtime_file.to_owned(),
            runtime_bytes: runtime_bytes.len() as u64,
            runtime_sha256: transcription::sha256_file(&store.runtime_path()).expect("hash"),
        };
        write_manifest_atomic(&store.manifest_path(), &manifest).expect("manifest");

        let shared_dir = store.shared_dir();
        fs::create_dir_all(&shared_dir).expect("shared dir");
        let mut shared = SharedManifest::default();
        for asset in SHARED_ASSETS {
            let bytes = format!("asset-{}", asset.id).into_bytes();
            let path = shared_dir.join(asset.runtime_file);
            fs::write(&path, &bytes).expect("asset");
            shared.assets.push(ManifestFile {
                id: asset.id.to_owned(),
                file: asset.file.to_owned(),
                compressed_bytes: asset.compressed_bytes,
                compressed_sha256: asset.compressed_sha256.to_owned(),
                runtime_file: asset.runtime_file.to_owned(),
                runtime_bytes: bytes.len() as u64,
                runtime_sha256: transcription::sha256_file(&path).expect("hash"),
            });
        }
        write_manifest_atomic(&shared_dir.join("manifest.json"), &shared).expect("shared manifest");
        store
    }

    /// The pinned table must agree with the Hugging Face index we recorded and
    /// transcribed from; a typo in one digest would fail every install of that
    /// pack.
    #[test]
    fn the_pack_table_matches_the_recorded_hf_index() {
        let index = include_str!("../../../docs/evidence/tinyasr-hf-model-index.tsv");
        let mut entries = std::collections::HashMap::new();
        for line in index.lines().skip(1) {
            let mut fields = line.split('\t');
            let path = fields.next().expect("path");
            let bytes: u64 = fields.next().expect("bytes").parse().expect("bytes number");
            let sha = fields.next().expect("sha");
            let file = path.strip_prefix("models/").expect("models/ prefix");
            entries.insert(file.to_owned(), (bytes, sha.to_owned()));
        }

        assert_eq!(PACKS.len(), 38, "38 language packs");
        let mut seen = std::collections::HashSet::new();
        for spec in PACKS {
            assert!(seen.insert(spec.id), "duplicate pack id {}", spec.id);
            assert_eq!(entries.len(), PACKS.len() + SHARED_ASSETS.len());
            let (bytes, sha) = entries
                .get(spec.file)
                .unwrap_or_else(|| panic!("{} missing from index", spec.file));
            assert_eq!(spec.compressed_bytes, *bytes, "{} size", spec.file);
            assert_eq!(spec.compressed_sha256, sha, "{} sha", spec.file);
            assert_eq!(spec.file.trim_end_matches(".gz"), spec.runtime_file);
            assert!(!spec.languages.is_empty(), "{} languages", spec.id);
            assert_eq!(spec.compressed_sha256.len(), 64);
        }
        assert_eq!(SHARED_ASSETS.len(), 3);
        for asset in SHARED_ASSETS {
            let (bytes, sha) = entries
                .get(asset.file)
                .unwrap_or_else(|| panic!("{} missing from index", asset.file));
            assert_eq!(asset.compressed_bytes, *bytes, "{} size", asset.file);
            assert_eq!(asset.compressed_sha256, sha, "{} sha", asset.file);
            assert_eq!(asset.file.trim_end_matches(".gz"), asset.runtime_file);
        }
        assert_eq!(entries.len(), PACKS.len() + SHARED_ASSETS.len());
    }

    #[test]
    fn every_pack_is_reachable_by_its_own_locale_prefix() {
        for spec in PACKS {
            for primary in spec.locale_primary {
                let locale = format!("{primary}-XX");
                assert_eq!(
                    pack_for_locale(&locale).id,
                    spec.id,
                    "{locale} should select {}",
                    spec.id
                );
                // The localised language must be one the selected pack accepts.
                let language = language_for_locale(&locale);
                assert!(
                    spec.languages.contains(&language),
                    "{locale} -> {language} not in {:?} for {}",
                    spec.languages,
                    spec.id
                );
            }
        }
    }

    #[test]
    fn locales_map_to_the_planned_packs_and_languages() {
        let cases = [
            ("zh-CN", "tinyasr-zh", "zh-Hans"),
            ("zh-Hans-CN", "tinyasr-zh", "zh-Hans"),
            ("zh-SG", "tinyasr-zh", "zh-Hans"),
            ("zh-TW", "tinyasr-zh", "zh-Hant"),
            ("zh-HK", "tinyasr-zh", "zh-Hant"),
            ("zh-Hant-TW", "tinyasr-zh", "zh-Hant"),
            ("zh_MO", "tinyasr-zh", "zh-Hant"),
            ("en-US", "tinyasr-en-es-it-pt", "en"),
            ("en_GB", "tinyasr-en-es-it-pt", "en"),
            ("es-ES", "tinyasr-en-es-it-pt", "es"),
            ("it-IT", "tinyasr-en-es-it-pt", "it"),
            ("pt-BR", "tinyasr-en-es-it-pt", "pt"),
            ("ru-RU", "tinyasr-en-ru-uk", "ru"),
            ("uk-UA", "tinyasr-en-ru-uk", "uk"),
            ("fr-FR", "tinyasr-fr-de", "fr"),
            ("de-DE", "tinyasr-fr-de", "de"),
            ("ja-JP", "tinyasr-ja", "ja"),
            ("ko-KR", "tinyasr-ko", "ko"),
            ("yue-HK", "tinyasr-yue", "yue"),
            ("vi-VN", "tinyasr-vi", "vi"),
            ("th-TH", "tinyasr-th-lo", "th"),
            ("lo-LA", "tinyasr-th-lo", "lo"),
            ("id-ID", "tinyasr-id-ms", "id"),
            ("ms-MY", "tinyasr-id-ms", "ms"),
            ("hi-IN", "tinyasr-hi-mr-ur", "hi"),
            ("mr-IN", "tinyasr-hi-mr-ur", "mr"),
            ("ur-PK", "tinyasr-hi-mr-ur", "ur"),
            ("bn-BD", "tinyasr-bn", "bn"),
            ("ar-SA", "tinyasr-ar", "ar"),
            ("he-IL", "tinyasr-he", "he"),
            ("el-GR", "tinyasr-el", "el"),
            ("fa-IR", "tinyasr-fa", "fa"),
            ("tr-TR", "tinyasr-tr-az", "tr"),
            ("az-AZ", "tinyasr-tr-az", "az"),
            ("pl-PL", "tinyasr-pl-cs-sk", "pl"),
            ("cs-CZ", "tinyasr-pl-cs-sk", "cs"),
            ("sk-SK", "tinyasr-pl-cs-sk", "sk"),
            ("ro-RO", "tinyasr-ro-sq", "ro"),
            ("sq-AL", "tinyasr-ro-sq", "sq"),
            ("hu-HU", "tinyasr-hu-fi-et", "hu"),
            ("fi-FI", "tinyasr-hu-fi-et", "fi"),
            ("et-EE", "tinyasr-hu-fi-et", "et"),
            ("nl-NL", "tinyasr-nl-sv-no-da-is-af", "nl"),
            ("sv-SE", "tinyasr-nl-sv-no-da-is-af", "sv"),
            ("no-NO", "tinyasr-nl-sv-no-da-is-af", "no"),
            ("nb-NO", "tinyasr-nl-sv-no-da-is-af", "no"),
            ("da-DK", "tinyasr-nl-sv-no-da-is-af", "da"),
            ("is-IS", "tinyasr-nl-sv-no-da-is-af", "is"),
            ("af-ZA", "tinyasr-nl-sv-no-da-is-af", "af"),
            ("bg-BG", "tinyasr-bg-sr-hr-bs-sl-mk", "bg"),
            ("sr-RS", "tinyasr-bg-sr-hr-bs-sl-mk", "sr"),
            ("hr-HR", "tinyasr-bg-sr-hr-bs-sl-mk", "hr"),
            ("bs-BA", "tinyasr-bg-sr-hr-bs-sl-mk", "bs"),
            ("sl-SI", "tinyasr-bg-sr-hr-bs-sl-mk", "sl"),
            ("mk-MK", "tinyasr-bg-sr-hr-bs-sl-mk", "mk"),
            ("am-ET", "tinyasr-am", "am"),
            ("be-BY", "tinyasr-be", "be"),
            ("km-KH", "tinyasr-en-km", "km"),
            ("gu-IN", "tinyasr-gu-bn-pa-si-or-as", "gu"),
            ("pa-IN", "tinyasr-gu-bn-pa-si-or-as", "pa"),
            ("si-LK", "tinyasr-gu-bn-pa-si-or-as", "si"),
            ("or-IN", "tinyasr-gu-bn-pa-si-or-as", "or"),
            ("as-IN", "tinyasr-gu-bn-pa-si-or-as", "as"),
            ("ka-GE", "tinyasr-ka-hy", "ka"),
            ("hy-AM", "tinyasr-ka-hy", "hy"),
            ("kk-KZ", "tinyasr-kk-ky", "kk"),
            ("ky-KG", "tinyasr-kk-ky", "ky"),
            ("ku-TR", "tinyasr-ku", "ku"),
            ("lt-LT", "tinyasr-lt-lv", "lt"),
            ("lv-LV", "tinyasr-lt-lv", "lv"),
            ("mn-MN", "tinyasr-mn", "mn"),
            ("my-MM", "tinyasr-my", "my"),
            ("ta-IN", "tinyasr-ta-te-kn-ml", "ta"),
            ("te-IN", "tinyasr-ta-te-kn-ml", "te"),
            ("kn-IN", "tinyasr-ta-te-kn-ml", "kn"),
            ("ml-IN", "tinyasr-ta-te-kn-ml", "ml"),
            ("tg-TJ", "tinyasr-tg", "tg"),
            ("tk-TM", "tinyasr-tk", "tk"),
            ("tt-RU", "tinyasr-tt-ba", "tt"),
            ("ba-RU", "tinyasr-tt-ba", "ba"),
            ("uz-UZ", "tinyasr-uz", "uz"),
        ];
        for (locale, pack, language) in cases {
            assert_eq!(pack_for_locale(locale).id, pack, "pack for {locale}");
            assert_eq!(
                language_for_locale(locale),
                language,
                "language for {locale}"
            );
            assert_eq!(pack_id_for_locale(locale), pack, "id for {locale}");
        }
    }

    #[test]
    fn an_unknown_locale_falls_back_to_english() {
        for locale in ["xx-YY", "", "C", "klingon", "qaa"] {
            assert_eq!(pack_for_locale(locale).id, DEFAULT_PACK_ID, "{locale:?}");
            assert_eq!(language_for_locale(locale), "en", "{locale:?}");
            assert_eq!(
                plan_for_setting("system", locale),
                TinyAsrPlan {
                    pack_id: DEFAULT_PACK_ID,
                    language: "en",
                    detect: false,
                }
            );
        }
    }

    #[test]
    fn setting_plans_cover_system_chinese_english_and_auto() {
        assert_eq!(
            plan_for_setting("system", "zh-CN"),
            TinyAsrPlan {
                pack_id: "tinyasr-zh",
                language: "zh-Hans",
                detect: false,
            }
        );
        assert_eq!(
            plan_for_setting("system", "zh-Hant-TW"),
            TinyAsrPlan {
                pack_id: "tinyasr-zh",
                language: "zh-Hant",
                detect: false,
            }
        );
        assert_eq!(
            plan_for_setting("system", "ja-JP"),
            TinyAsrPlan {
                pack_id: "tinyasr-ja",
                language: "ja",
                detect: false,
            }
        );
        // Explicit Chinese follows the system script for the script variant.
        assert_eq!(
            plan_for_setting("zh", "en-US"),
            TinyAsrPlan {
                pack_id: "tinyasr-zh",
                language: "zh-Hans",
                detect: false,
            }
        );
        assert_eq!(
            plan_for_setting("zh", "zh-HK"),
            TinyAsrPlan {
                pack_id: "tinyasr-zh",
                language: "zh-Hant",
                detect: false,
            }
        );
        assert_eq!(
            plan_for_setting("en", "zh-CN"),
            TinyAsrPlan {
                pack_id: DEFAULT_PACK_ID,
                language: "en",
                detect: false,
            }
        );
        assert_eq!(
            plan_for_setting("auto", "fr-FR"),
            TinyAsrPlan {
                pack_id: "tinyasr-fr-de",
                language: "fr",
                detect: true,
            }
        );
        // Unknown values behave like `system`, matching `language::normalize`.
        assert_eq!(
            plan_for_setting("klingon", "de-DE"),
            TinyAsrPlan {
                pack_id: "tinyasr-fr-de",
                language: "de",
                detect: false,
            }
        );
        assert_eq!(plan_for_setting("auto", "xx-YY").detect, true);
        assert_eq!(plan_for_setting("auto", "xx-YY").language, "en");
    }

    #[test]
    fn verify_accepts_a_complete_fake_installation_and_catches_corruption() {
        let root = temp_root("verify");
        let spec = pack_spec("tinyasr-zh").expect("zh spec");
        let store = write_fake_installation(&root, spec);
        store.verify().expect("complete installation verifies");
        assert!(store.status().installed);
        assert_eq!(store.resolved(), Some(store.runtime_path()));

        // A single changed byte in the runtime is detected by the manifest hash.
        let runtime = store.runtime_path();
        let original = fs::read(&runtime).expect("runtime read");
        let mut changed = original.clone();
        changed[0] ^= 0xff;
        fs::write(&runtime, &changed).expect("tamper");
        assert!(matches!(
            store.verify(),
            Err(Error::Conflict { ref code, .. }) if code == codes::MODEL_INVALID
        ));
        // Status checks manifests and sizes without hashing; only verify
        // catches a same-size tamper.
        assert!(
            store.status().installed,
            "size still matches until verify runs"
        );

        // Truncating the runtime fails the size check and the fast status.
        fs::write(&runtime, &original[..original.len() - 1]).expect("truncate");
        assert!(matches!(
            store.verify(),
            Err(Error::Conflict { ref code, .. }) if code == codes::MODEL_INVALID
        ));
        assert!(!store.status().installed);

        // A missing runtime reports MODEL_MISSING.
        fs::remove_file(&runtime).expect("remove runtime");
        assert!(matches!(
            store.verify(),
            Err(Error::Conflict { ref code, .. }) if code == codes::MODEL_MISSING
        ));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn verify_requires_every_shared_asset() {
        let root = temp_root("shared-missing");
        let spec = pack_spec("tinyasr-ja").expect("ja spec");
        let store = write_fake_installation(&root, spec);
        store.verify().expect("complete");
        assert!(store.status().installed);

        // Shared assets are part of the pack's contract.
        fs::remove_file(store.shared_tinylid()).expect("remove tinylid");
        assert!(matches!(
            store.verify(),
            Err(Error::Conflict { ref code, .. }) if code == codes::MODEL_MISSING
        ));
        assert!(!store.status().installed);

        // Missing pack manifest also reports MODEL_MISSING.
        let root = temp_root("manifest-missing");
        let store = write_fake_installation(&root, spec);
        fs::remove_file(store.manifest_path()).expect("remove manifest");
        assert!(matches!(
            store.verify(),
            Err(Error::Conflict { ref code, .. }) if code == codes::MODEL_MISSING
        ));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn status_sums_compressed_sizes_and_files_on_disk() {
        let root = temp_root("status-math");
        let spec = pack_spec("tinyasr-ko").expect("ko spec");
        let store = TinyAsrStore::new(&root, spec);
        let shared_total: u64 = SHARED_ASSETS
            .iter()
            .map(|asset| asset.compressed_bytes)
            .sum();
        let expected_bytes = spec.compressed_bytes + shared_total;

        let missing = store.status();
        assert_eq!(missing.id, "tinyasr-ko");
        assert_eq!(missing.file, "ko.tzf.gz");
        assert_eq!(missing.engine, "tinyasr");
        assert_eq!(missing.license, "GPL-3.0-or-later (tinyasr)");
        assert_eq!(missing.bytes, expected_bytes);
        assert_eq!(missing.bytes_on_disk, 0);
        assert!(!missing.installed);
        assert!(!missing.bundled);

        fs::create_dir_all(store.dir()).expect("pack dir");
        fs::write(store.partial(), vec![0u8; 1024]).expect("pack partial");
        let partial = store.status();
        assert!(!partial.installed);
        assert_eq!(partial.bytes_on_disk, 1024);
        assert_eq!(partial.bytes, expected_bytes);

        let store = write_fake_installation(&root, spec);
        let installed = store.status();
        assert!(installed.installed);
        assert_eq!(installed.bytes, expected_bytes);
        // Progress is measured in download units: a verified runtime file
        // counts as its compressed archive, not its decompressed size.
        // The leftover 1024-byte partial from above is still on disk.
        assert_eq!(installed.bytes_on_disk, expected_bytes + 1024);

        // Another pack's untouched store must not look partial just because the
        // shared assets already exist on disk.
        let other = TinyAsrStore::new(&root, pack_spec("tinyasr-am").expect("am spec"));
        assert_eq!(other.status().bytes_on_disk, 0);
        assert!(!other.status().installed);

        // Deleting removes the pack directory and leaves shared assets alone.
        store.delete().expect("delete");
        assert!(!store.dir().exists());
        assert!(store.shared_vad().exists());
        assert!(!store.status().installed);
        store.delete().expect("delete twice");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn gzip_extraction_writes_the_runtime_and_reports_its_hash() {
        let root = temp_root("gzip");
        let archive = root.join("sample.tzf.gz");
        let runtime_bytes = b"decompressed tinyasr payload".repeat(100);
        fs::write(&archive, gzip_bytes(&runtime_bytes)).expect("write gzip");
        let staging = root.join("sample.tzf.staging");
        let (bytes, sha) = decompress_gzip_to(&archive, &staging).expect("decompress");
        assert_eq!(bytes, runtime_bytes.len() as u64);
        assert_eq!(sha, transcription::sha256_file(&staging).expect("hash"));
        assert_eq!(fs::read(&staging).expect("staging"), runtime_bytes);

        // A corrupt archive is MODEL_INVALID and leaves no staging file.
        let corrupt = root.join("corrupt.tzf.gz");
        let mut bad = gzip_bytes(&runtime_bytes);
        let middle = bad.len() / 2;
        bad[middle] ^= 0xff;
        fs::write(&corrupt, &bad).expect("corrupt gzip");
        let staging = root.join("corrupt.staging");
        assert!(matches!(
            decompress_gzip_to(&corrupt, &staging),
            Err(Error::Conflict { ref code, .. }) if code == codes::MODEL_INVALID
        ));
        assert!(!staging.exists());

        // A truncated gzip is refused the same way.
        let truncated = root.join("truncated.tzf.gz");
        let full = gzip_bytes(&runtime_bytes);
        fs::write(&truncated, &full[..full.len() / 2]).expect("truncated gzip");
        let staging = root.join("truncated.staging");
        assert!(matches!(
            decompress_gzip_to(&truncated, &staging),
            Err(Error::Conflict { ref code, .. }) if code == codes::MODEL_INVALID
        ));
        assert!(!staging.exists());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn compressed_verification_rejects_wrong_size_and_hash() {
        let root = temp_root("compressed");
        let archive = root.join("pack.tzf.gz.partial");
        let payload = gzip_bytes(b"tinyasr");
        let sha = transcription::sha256_file(&{
            let full = root.join("full");
            fs::write(&full, &payload).expect("full");
            full
        })
        .expect("hash");

        // Truncated: MODEL_DOWNLOAD and the partial is kept for resuming.
        fs::write(&archive, &payload[..payload.len() / 2]).expect("partial");
        assert!(matches!(
            verify_compressed(&archive, payload.len() as u64, &sha, "test pack"),
            Err(Error::Conflict { ref code, .. }) if code == codes::MODEL_DOWNLOAD
        ));
        assert!(archive.exists());

        // Full size, wrong hash: MODEL_INVALID and the useless partial is dropped.
        let mut wrong = payload.clone();
        wrong[0] ^= 0xff;
        fs::write(&archive, &wrong).expect("wrong");
        assert!(matches!(
            verify_compressed(&archive, payload.len() as u64, &sha, "test pack"),
            Err(Error::Conflict { ref code, .. }) if code == codes::MODEL_INVALID
        ));
        assert!(!archive.exists());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn paths_and_mirror_urls_match_the_layout() {
        let root = temp_root("paths");
        let spec = pack_spec("tinyasr-en-es-it-pt").expect("en spec");
        let store = TinyAsrStore::for_id(&root, spec.id).expect("store");
        assert_eq!(store.dir(), root.join("models/tinyasr/tinyasr-en-es-it-pt"));
        assert_eq!(
            store.pack_tzf(),
            root.join("models/tinyasr/tinyasr-en-es-it-pt/en-es-it-pt.tzf")
        );
        assert_eq!(
            store.shared_vad(),
            root.join("models/tinyasr/shared/silero_vad.onnx")
        );
        assert_eq!(
            store.shared_tinylid(),
            root.join("models/tinyasr/shared/tinylid.bin")
        );
        assert_eq!(
            store.shared_tinypar(),
            root.join("models/tinyasr/shared/tinypar.tpar")
        );
        assert!(TinyAsrStore::for_id(&root, "tinyasr-missing").is_none());

        let urls = mirror_urls("zh.tzf.gz");
        assert_eq!(urls.len(), 3);
        assert!(urls[0].starts_with("https://huggingface.co/TelegramMessenger/TinyASR/"));
        for url in &urls {
            assert!(url.ends_with("/models/zh.tzf.gz"), "{url}");
        }
        fs::remove_dir_all(&root).ok();
    }
}
