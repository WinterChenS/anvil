//! Pi provider accounts: the built-in providers, and the two files that say
//! whether each one is usable.
//!
//! Pi authenticates per provider, not per model. A credential lives either in
//! `~/.pi/agent/auth.json` (`{"<provider>": {"type": "api_key" | "oauth", …}}`)
//! or as an `apiKey` on a hand-written provider in `~/.pi/agent/models.json`.
//! The models page manages accounts here for the same reason pi does: a model
//! list without a credential is a list of models nobody can call.
//!
//! The catalogue below is the set of providers pi 1.6 ships, with the
//! authentication each one accepts. It is a copy on purpose: reading it out of
//! the installed bundle would mean loading a Node module from the app, and the
//! answer changes only when pi's own release notes say so. `pi auth check
//! --provider <id>` remains the authority on whether a credential resolves.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::{Error, Result};
use crate::model::{PI_THINKING_LEVELS, declared_thinking_levels, effective_number, merged_declaration};

/// One extra value a provider needs beside the key.
///
/// Cloudflare wants an account (and gateway) id, Azure a resource URL, Vertex a
/// project and location. Pi reads them from the credential's `env` object, so
/// the form writes them there instead of inventing a second store.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtraField {
    /// Environment variable pi reads the value from.
    pub env: &'static str,
    /// What the field is, for the form label.
    pub label: &'static str,
    pub required: bool,
}

/// A provider pi ships with.
#[derive(Debug, Clone, Copy)]
pub struct ProviderSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub base_url: Option<&'static str>,
    /// Default API protocol, used to prefill a custom provider.
    pub api: &'static str,
    /// Environment variable pi falls back to when no credential is stored.
    pub key_env: Option<&'static str>,
    /// False for providers authenticated only by ambient cloud credentials.
    pub supports_key: bool,
    /// Label of the OAuth option; `None` means pi cannot sign in to it.
    pub oauth_label: Option<&'static str>,
    /// The OAuth option is backed by a paid subscription.
    pub oauth_subscription: bool,
    pub extra: &'static [ExtraField],
}

const CF_ACCOUNT: ExtraField = ExtraField {
    env: "CLOUDFLARE_ACCOUNT_ID",
    label: "Account ID",
    required: true,
};
const CF_GATEWAY: ExtraField = ExtraField {
    env: "CLOUDFLARE_GATEWAY_ID",
    label: "Gateway ID",
    required: true,
};
const AZURE_BASE: ExtraField = ExtraField {
    env: "AZURE_OPENAI_BASE_URL",
    label: "Resource URL",
    required: false,
};
const GCP_PROJECT: ExtraField = ExtraField {
    env: "GOOGLE_CLOUD_PROJECT",
    label: "Project ID",
    required: false,
};
const GCP_LOCATION: ExtraField = ExtraField {
    env: "GOOGLE_CLOUD_LOCATION",
    label: "Location",
    required: false,
};
const AWS_REGION: ExtraField = ExtraField {
    env: "AWS_REGION",
    label: "Region",
    required: false,
};

/// Pi 1.6's built-in providers, ordered as pi registers them.
///
/// Only providers pi can sign in to carry `oauth_label`; a provider with
/// neither OAuth nor `supports_key` (none today) would be ambient-only.
pub const PROVIDERS: &[ProviderSpec] = &[
    ProviderSpec {
        id: "amazon-bedrock",
        name: "Amazon Bedrock",
        base_url: None,
        api: "bedrock-converse-stream",
        key_env: Some("AWS_BEARER_TOKEN_BEDROCK"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[AWS_REGION],
    },
    ProviderSpec {
        id: "ant-ling",
        name: "Ant Ling",
        base_url: Some("https://api.ant-ling.com/v1"),
        api: "openai-completions",
        key_env: Some("ANT_LING_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "anthropic",
        name: "Anthropic",
        base_url: Some("https://api.anthropic.com"),
        api: "anthropic-messages",
        key_env: Some("ANTHROPIC_API_KEY"),
        supports_key: true,
        oauth_label: Some("Claude Pro/Max"),
        oauth_subscription: true,
        extra: &[],
    },
    ProviderSpec {
        id: "azure",
        name: "Azure OpenAI",
        base_url: None,
        api: "openai-completions",
        key_env: Some("AZURE_OPENAI_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[AZURE_BASE],
    },
    ProviderSpec {
        id: "baseten",
        name: "Baseten",
        base_url: Some("https://inference.baseten.co/v1"),
        api: "openai-completions",
        key_env: Some("BASETEN_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "cerebras",
        name: "Cerebras",
        base_url: Some("https://api.cerebras.ai/v1"),
        api: "openai-completions",
        key_env: Some("CEREBRAS_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "cloudflare-ai-gateway",
        name: "Cloudflare AI Gateway",
        base_url: None,
        api: "openai-completions",
        key_env: Some("CLOUDFLARE_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[CF_ACCOUNT, CF_GATEWAY],
    },
    ProviderSpec {
        id: "cloudflare-workers-ai",
        name: "Cloudflare Workers AI",
        base_url: None,
        api: "openai-completions",
        key_env: Some("CLOUDFLARE_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[CF_ACCOUNT],
    },
    ProviderSpec {
        id: "deepseek",
        name: "DeepSeek",
        base_url: Some("https://api.deepseek.com"),
        api: "openai-completions",
        key_env: Some("DEEPSEEK_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "fireworks",
        name: "Fireworks",
        base_url: Some("https://api.fireworks.ai/inference/v1"),
        api: "openai-completions",
        key_env: Some("FIREWORKS_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "github-copilot",
        name: "GitHub Copilot",
        base_url: None,
        api: "openai-completions",
        key_env: Some("COPILOT_GITHUB_TOKEN"),
        supports_key: true,
        oauth_label: Some("GitHub Copilot"),
        oauth_subscription: true,
        extra: &[],
    },
    ProviderSpec {
        id: "google",
        name: "Google Gemini",
        base_url: None,
        api: "google-generative-ai",
        key_env: Some("GEMINI_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "google-vertex",
        name: "Google Vertex AI",
        base_url: None,
        api: "google-vertex",
        key_env: Some("GOOGLE_CLOUD_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[GCP_PROJECT, GCP_LOCATION],
    },
    ProviderSpec {
        id: "groq",
        name: "Groq",
        base_url: Some("https://api.groq.com/openai/v1"),
        api: "openai-completions",
        key_env: Some("GROQ_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "huggingface",
        name: "Hugging Face",
        base_url: None,
        api: "openai-completions",
        key_env: Some("HF_TOKEN"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "kimi-coding",
        name: "Kimi For Coding",
        base_url: None,
        api: "openai-completions",
        key_env: Some("KIMI_API_KEY"),
        supports_key: true,
        oauth_label: Some("Kimi Code"),
        oauth_subscription: true,
        extra: &[],
    },
    ProviderSpec {
        id: "meta",
        name: "Meta",
        base_url: None,
        api: "openai-responses",
        key_env: Some("META_API_KEY"),
        supports_key: true,
        oauth_label: Some("Meta"),
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "minimax",
        name: "MiniMax",
        base_url: None,
        api: "anthropic-messages",
        key_env: Some("MINIMAX_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "minimax-cn",
        name: "MiniMax (China)",
        base_url: None,
        api: "anthropic-messages",
        key_env: Some("MINIMAX_CN_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "mistral",
        name: "Mistral",
        base_url: Some("https://api.mistral.ai"),
        api: "mistral-conversations",
        key_env: Some("MISTRAL_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "moonshotai",
        name: "Moonshot AI",
        base_url: None,
        api: "openai-completions",
        key_env: Some("MOONSHOT_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "moonshotai-cn",
        name: "Moonshot AI (China)",
        base_url: None,
        api: "openai-completions",
        key_env: Some("MOONSHOT_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "nvidia",
        name: "NVIDIA NIM",
        base_url: None,
        api: "openai-completions",
        key_env: Some("NVIDIA_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "openai",
        name: "OpenAI",
        base_url: Some("https://api.openai.com/v1"),
        api: "openai-responses",
        key_env: Some("OPENAI_API_KEY"),
        supports_key: true,
        oauth_label: Some("Sign in with ChatGPT"),
        oauth_subscription: true,
        extra: &[],
    },
    ProviderSpec {
        id: "openai-codex",
        name: "OpenAI Codex",
        base_url: None,
        api: "openai-codex-responses",
        key_env: None,
        supports_key: false,
        oauth_label: Some("ChatGPT Plus/Pro"),
        oauth_subscription: true,
        extra: &[],
    },
    ProviderSpec {
        id: "opencode",
        name: "OpenCode Zen",
        base_url: None,
        api: "openai-completions",
        key_env: Some("OPENCODE_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "opencode-go",
        name: "OpenCode Go",
        base_url: None,
        api: "openai-completions",
        key_env: Some("OPENCODE_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "openrouter",
        name: "OpenRouter",
        base_url: Some("https://openrouter.ai/api/v1"),
        api: "openai-completions",
        key_env: Some("OPENROUTER_API_KEY"),
        supports_key: true,
        oauth_label: Some("Sign in with OpenRouter"),
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "qwen-token-plan",
        name: "Qwen Token Plan Team",
        base_url: None,
        api: "openai-completions",
        key_env: Some("QWEN_TOKEN_PLAN_TEAM_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "qwen-token-plan-cn",
        name: "Qwen Token Plan Team (China)",
        base_url: None,
        api: "openai-completions",
        key_env: Some("QWEN_TOKEN_PLAN_TEAM_CN_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "qwen-token-plan-individual",
        name: "Qwen Token Plan Individual",
        base_url: None,
        api: "openai-completions",
        key_env: Some("QWEN_TOKEN_PLAN_INDIVIDUAL_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "qwen-token-plan-individual-cn",
        name: "Qwen Token Plan Individual (China)",
        base_url: None,
        api: "openai-completions",
        key_env: Some("QWEN_TOKEN_PLAN_INDIVIDUAL_CN_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "radius",
        name: "Radius",
        base_url: None,
        api: "pi-messages",
        key_env: Some("RADIUS_API_KEY"),
        supports_key: true,
        oauth_label: Some("Radius"),
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "together",
        name: "Together AI",
        base_url: Some("https://api.together.xyz/v1"),
        api: "openai-completions",
        key_env: Some("TOGETHER_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "typesafe",
        name: "TypeSafe",
        base_url: None,
        api: "openai-completions",
        key_env: Some("TYPESAFE_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "vercel-ai-gateway",
        name: "Vercel AI Gateway",
        base_url: None,
        api: "openai-completions",
        key_env: Some("AI_GATEWAY_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "xai",
        name: "xAI",
        base_url: Some("https://api.x.ai/v1"),
        api: "openai-responses",
        key_env: Some("XAI_API_KEY"),
        supports_key: true,
        oauth_label: Some("SuperGrok or X Premium"),
        oauth_subscription: true,
        extra: &[],
    },
    ProviderSpec {
        id: "xiaomi",
        name: "Xiaomi MiMo",
        base_url: None,
        api: "openai-completions",
        key_env: Some("XIAOMI_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "xiaomi-token-plan-ams",
        name: "Xiaomi MiMo Token Plan (Amsterdam)",
        base_url: None,
        api: "openai-completions",
        key_env: Some("XIAOMI_TOKEN_PLAN_AMS_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "xiaomi-token-plan-cn",
        name: "Xiaomi MiMo Token Plan (China)",
        base_url: None,
        api: "openai-completions",
        key_env: Some("XIAOMI_TOKEN_PLAN_CN_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "xiaomi-token-plan-sgp",
        name: "Xiaomi MiMo Token Plan (Singapore)",
        base_url: None,
        api: "openai-completions",
        key_env: Some("XIAOMI_TOKEN_PLAN_SGP_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "zai",
        name: "Z.AI Coding Plan",
        base_url: None,
        api: "openai-completions",
        key_env: Some("ZAI_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
    ProviderSpec {
        id: "zai-coding-cn",
        name: "Z.AI Coding Plan (China)",
        base_url: None,
        api: "openai-completions",
        key_env: Some("ZAI_CODING_CN_API_KEY"),
        supports_key: true,
        oauth_label: None,
        oauth_subscription: false,
        extra: &[],
    },
];

/// Look one spec up by id.
pub fn spec(id: &str) -> Option<&'static ProviderSpec> {
    PROVIDERS.iter().find(|provider| provider.id == id)
}

/// API protocols a custom provider may declare, in the order the form offers
/// them. Anything else pi supports is an extension-level concern.
pub const CUSTOM_APIS: &[&str] = &[
    "openai-completions",
    "openai-responses",
    "anthropic-messages",
    "google-generative-ai",
];

/// One provider as the models page sees it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAccount {
    pub id: String,
    pub name: String,
    pub base_url: Option<String>,
    pub api: String,
    pub key_env: Option<String>,
    pub supports_key: bool,
    pub oauth_label: Option<String>,
    pub oauth_subscription: bool,
    pub extra: Vec<ExtraField>,
    /// `oauth`, `api_key`, or `None` when nothing is stored for it.
    pub credential: Option<String>,
    /// `builtin` for pi's own providers, `custom` for a `models.json` entry.
    pub source: String,
    /// A `baseUrl` written in `models.json` for this provider (a proxy, say).
    pub base_url_override: Option<String>,
    /// Masked tail of the stored key, so the page can say which key is in use
    /// without ever shipping the key itself to the webview.
    pub key_hint: Option<String>,
    /// Models the `models.json` entry declares (custom providers only).
    pub models: Vec<String>,
    /// The limits each of those models runs under, as pi reads them.
    ///
    /// A declared window far above what the upstream really serves makes both
    /// the context gauge and pi's own compaction threshold wrong: the gauge
    /// reads a few percent while the provider is about to cut the stream.
    pub model_limits: Vec<ProviderModelLimits>,
}

/// One model of a provider, with the numbers pi runs it under.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelLimits {
    pub id: String,
    /// `None` when the entry does not say (pi then uses the provider default).
    pub context_window: Option<i64>,
    pub max_tokens: Option<i64>,
    /// Whether the reader corrected a number, as opposed to the model declaring
    /// it. The page shows a corrected row differently, and only a corrected row
    /// can be handed back to the catalogue value.
    pub overridden: bool,
    /// Whether the declaration pi composes says this model can think at all.
    ///
    /// `false` covers both "declared off" and "nothing said". That is why a
    /// save does not turn an unchecked box into `reasoning: false` for a model
    /// that never mentioned it: saving a window must not switch thinking off on
    /// a model pi itself ships as a reasoning model.
    pub reasoning: bool,
    /// The ladder that same declaration offers, narrowest first.
    pub thinking_levels: Vec<String>,
    /// Compaction budget for this model, from `settings.json`
    /// (`compaction.modelOverrides["<provider>/<model>"]`). `None` means pi's
    /// global default runs — the editor shows the field as untouched.
    pub reserve_tokens: Option<i64>,
    pub keep_recent_tokens: Option<i64>,
}

/// The two numbers pi will run each model of a `models.json` provider under.
///
/// `models` carries what a sync or the custom-provider form declared;
/// `modelOverrides` is the reader's correction on top and wins per number, which
/// is the order pi itself composes them in. An override for a model `models`
/// does not list still counts: for a provider pi ships with, that is the only
/// place the numbers can live.
///
/// `compaction` is the `compaction.modelOverrides` object of `settings.json`,
/// keyed `"<provider>/<model>"`. It is read here as well because the editor
/// shows all of a model's limits in one place, and a value the page cannot see
/// is a value the reader will overwrite by accident.
fn model_limits_of(
    provider_id: &str,
    entry: Option<&Value>,
    compaction: &Map<String, Value>,
) -> Vec<ProviderModelLimits> {
    let Some(entry) = entry else {
        return Vec::new();
    };
    let corrections = entry
        .get("modelOverrides")
        .and_then(Value::as_object);
    let mut rows: Vec<ProviderModelLimits> = Vec::new();
    if let Some(models) = entry.get("models").and_then(Value::as_array) {
        for item in models {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .or_else(|| item.as_str())
                .map(str::trim)
                .filter(|id| !id.is_empty());
            let Some(id) = id else { continue };
            let correction = corrections.and_then(|map| map.get(id));
            rows.push(limits_row(
                provider_id,
                id,
                Some(item),
                correction,
                compaction,
            ));
        }
    }
    if let Some(corrections) = corrections {
        for (id, value) in corrections {
            if rows.iter().any(|row| row.id == *id) {
                continue;
            }
            rows.push(limits_row(provider_id, id, None, Some(value), compaction));
        }
    }
    rows
}

/// One row of the limits editor, composed the way pi composes it.
fn limits_row(
    provider_id: &str,
    id: &str,
    declared: Option<&Value>,
    correction: Option<&Value>,
    compaction: &Map<String, Value>,
) -> ProviderModelLimits {
    let composed = merged_declaration(declared, correction);
    let budget = compaction.get(&format!("{provider_id}/{id}"));
    ProviderModelLimits {
        id: id.to_string(),
        context_window: effective_number(declared, correction, "contextWindow"),
        max_tokens: effective_number(declared, correction, "maxTokens"),
        overridden: correction.is_some(),
        reasoning: composed
            .get("reasoning")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        thinking_levels: declared_thinking_levels(&composed),
        reserve_tokens: budget
            .and_then(|value| value.get("reserveTokens"))
            .and_then(Value::as_i64),
        keep_recent_tokens: budget
            .and_then(|value| value.get("keepRecentTokens"))
            .and_then(Value::as_i64),
    }
}

/// The catalogue plus what is stored for it right now.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSnapshot {
    pub accounts: Vec<ProviderAccount>,
    pub auth_path: String,
    pub models_path: String,
    /// Protocols a custom provider may use.
    pub custom_apis: Vec<String>,
    /// Files that exist but could not be read. A credential store that does not
    /// parse would otherwise look like "nothing is configured", and the next
    /// write would overwrite it.
    pub warnings: Vec<String>,
    /// pi's `compaction.enabled`, resolved the way pi resolves it.
    ///
    /// Global by design: every session of this install reads the same switch,
    /// so a bot page can show it but cannot own it. A missing key means on,
    /// because that is pi's own default and reporting "off" would be a lie.
    pub compaction_enabled: bool,
}

/// Pi's agent directory.
///
/// Precedence is the one the host applies at startup: the bundled runtime wins
/// (ADR 0009 — its `PI_CODING_AGENT_DIR` is the Anvil data directory), then an
/// explicit `PI_CODING_AGENT_DIR`, then `~/.pi/agent`.
pub fn config_dir(home: &Path) -> PathBuf {
    if let Some(bundle) = crate::runtime::bundled::active() {
        return bundle.agent_dir.clone();
    }
    if let Some(dir) = std::env::var_os("PI_CODING_AGENT_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    home.join(".pi").join("agent")
}

pub fn auth_file(home: &Path) -> PathBuf {
    config_dir(home).join("auth.json")
}

pub fn models_file(home: &Path) -> PathBuf {
    config_dir(home).join("models.json")
}

pub fn settings_file(home: &Path) -> PathBuf {
    config_dir(home).join("settings.json")
}

/// Read a JSON object file, or an empty one when it is missing.
///
/// A file that exists but does not parse is an error, not an empty object:
/// treating it as empty would let the next write replace a credential store the
/// user still needs — and the symptom would be every provider silently logging
/// out. `common::read_json` swallows parse errors, which is right for a read-only
/// inventory and wrong for a read-modify-write.
fn read_object(path: &Path, limit: usize) -> Result<Map<String, Value>> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => return Err(error.into()),
    };
    if metadata.len() as usize > limit {
        return Err(Error::Rejected(format!(
            "{} is larger than {limit} bytes; refusing to read it",
            path.display()
        )));
    }
    let text = std::fs::read_to_string(path)?;
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(Error::Rejected(format!(
            "{} is not a JSON object; fix or remove it first",
            path.display()
        ))),
        Err(error) => Err(Error::Rejected(format!(
            "{} does not parse ({error}); fix or remove it first",
            path.display()
        ))),
    }
}

/// Write JSON the way pi does: two-space indent, trailing newline, and a
/// temp file renamed over the original so a crash cannot truncate a key store.
fn write_object(path: &Path, value: &Map<String, Value>) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut text = serde_json::to_string_pretty(&Value::Object(value.clone()))
        .map_err(|error| Error::Rejected(format!("encode {}: {error}", path.display())))?;
    text.push('\n');
    let tmp = path.with_extension("json.anvil-tmp");
    std::fs::write(&tmp, text.as_bytes())?;
    restrict(&tmp)?;
    std::fs::rename(&tmp, path)?;
    restrict(path)?;
    Ok(())
}

/// Keep a credential file readable by its owner only (no-op on Windows, where
/// the file inherits the profile's ACL).
fn restrict(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path)?.permissions();
        permissions.set_mode(0o600);
        std::fs::set_permissions(path, permissions)?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Mask a key for display: provider keys are long enough that the last four
/// characters identify one without being usable.
fn key_hint(key: &str) -> String {
    let trimmed = key.trim();
    let tail: String = trimmed
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if trimmed.chars().count() <= 8 {
        "••••".to_string()
    } else {
        format!("••••{tail}")
    }
}

/// The whole catalogue with the credentials currently stored.
pub fn snapshot(home: &Path) -> ProviderSnapshot {
    let mut warnings = Vec::new();
    let auth = match read_object(&auth_file(home), 1 << 20) {
        Ok(map) => map,
        Err(error) => {
            warnings.push(error.to_string());
            Map::new()
        }
    };
    let models = match read_object(&models_file(home), 8 << 20) {
        Ok(map) => map,
        Err(error) => {
            warnings.push(error.to_string());
            Map::new()
        }
    };
    let configured = models
        .get("providers")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    // pi's own switches live in `settings.json`, beside the model list. The
    // per-model compaction budgets are read from there too: one editor, one
    // answer about what a model will really run with.
    let settings = match read_object(&settings_file(home), 1 << 20) {
        Ok(map) => map,
        Err(error) => {
            warnings.push(error.to_string());
            Map::new()
        }
    };
    let compaction = settings
        .get("compaction")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let compaction_overrides = compaction
        .get("modelOverrides")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let compaction_enabled = compaction
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let mut accounts: Vec<ProviderAccount> = PROVIDERS
        .iter()
        .map(|spec| {
            let stored = auth.get(spec.id);
            let credential = stored
                .and_then(|value| value.get("type"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let hint = stored
                .and_then(|value| value.get("key"))
                .and_then(Value::as_str)
                .map(key_hint);
            let entry = configured.get(spec.id);
            ProviderAccount {
                id: spec.id.to_string(),
                name: spec.name.to_string(),
                base_url: spec.base_url.map(str::to_string),
                api: spec.api.to_string(),
                key_env: spec.key_env.map(str::to_string),
                supports_key: spec.supports_key,
                oauth_label: spec.oauth_label.map(str::to_string),
                oauth_subscription: spec.oauth_subscription,
                extra: spec.extra.to_vec(),
                credential,
                source: "builtin".to_string(),
                base_url_override: entry
                    .and_then(|value| value.get("baseUrl"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                key_hint: hint,
                models: Vec::new(),
                model_limits: model_limits_of(spec.id, entry, &compaction_overrides),
            }
        })
        .collect();

    // A provider pi does not ship with is a `models.json` entry. Those are
    // accounts too: a custom endpoint is authenticated by the `apiKey` next to
    // it, and pi never records that in `auth.json`.
    for (id, entry) in &configured {
        if spec(id).is_some() {
            continue;
        }
        let key = entry
            .get("apiKey")
            .or_else(|| entry.get("api_key"))
            .and_then(Value::as_str);
        let declared: Vec<Value> = entry
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let models: Vec<String> = declared
            .iter()
            .filter_map(|item| item.get("id").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        accounts.push(ProviderAccount {
            id: id.clone(),
            name: entry
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| id.clone()),
            base_url: entry
                .get("baseUrl")
                .and_then(Value::as_str)
                .map(str::to_string),
            api: entry
                .get("api")
                .and_then(Value::as_str)
                .unwrap_or("openai-completions")
                .to_string(),
            key_env: None,
            supports_key: true,
            oauth_label: None,
            oauth_subscription: false,
            extra: Vec::new(),
            credential: key.filter(|value| !value.trim().is_empty()).map(|_| "api_key".to_string()),
            source: "custom".to_string(),
            base_url_override: None,
            key_hint: key.map(key_hint),
            models,
            model_limits: model_limits_of(id, Some(entry), &compaction_overrides),
        });
    }

    ProviderSnapshot {
        accounts,
        auth_path: auth_file(home).display().to_string(),
        models_path: models_file(home).display().to_string(),
        custom_apis: CUSTOM_APIS.iter().map(|api| api.to_string()).collect(),
        warnings,
        compaction_enabled,
    }
}

/// Store a provider credential exactly as pi's own sign-in flow returns it.
///
/// The models page writes API keys itself (the shape is two fields), but a
/// browser sign-in produces a token bundle only the flow itself can author —
/// refresh token, expiry, per-provider extras. Those arrive here as the flow's
/// JSON and are stored verbatim: reshaping them would break pi's refresh.
pub fn store_credential(home: &Path, provider_id: &str, credential: Value) -> Result<()> {
    let id = provider_id.trim();
    if id.is_empty() {
        return Err(Error::Rejected("provider id must not be empty".into()));
    }
    let Value::Object(credential) = credential else {
        return Err(Error::Rejected(
            "a credential must be a JSON object".into(),
        ));
    };
    match credential.get("type").and_then(Value::as_str) {
        Some("api_key") | Some("oauth") => {}
        _ => {
            return Err(Error::Rejected(
                "a credential must carry type \"api_key\" or \"oauth\"".into(),
            ))
        }
    }
    let mut auth = read_object(&auth_file(home), 1 << 20)?;
    auth.insert(id.to_string(), Value::Object(credential));
    write_object(&auth_file(home), &auth)
}

/// Store an API key for a provider, replacing whatever pi had for it.
///
/// This writes the same shape `pi auth login --api-key` writes, so the terminal
/// and the app share one credential: `{"type": "api_key", "key": …, "env": {…}}`.
pub fn set_key(home: &Path, provider_id: &str, key: &str, env: &[(String, String)]) -> Result<()> {
    let id = provider_id.trim();
    if id.is_empty() {
        return Err(Error::Rejected("provider id must not be empty".into()));
    }
    if key.trim().is_empty() {
        return Err(Error::Rejected("API key must not be empty".into()));
    }
    if id.starts_with('.') || id.contains(char::is_whitespace) {
        return Err(Error::Rejected(format!("provider id {id:?} is not usable")));
    }
    let mut auth = read_object(&auth_file(home), 1 << 20)?;
    let mut credential = Map::new();
    credential.insert("type".to_string(), Value::String("api_key".into()));
    credential.insert("key".to_string(), Value::String(key.trim().to_string()));
    let mut extra = Map::new();
    for (name, value) in env {
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() || value.is_empty() {
            continue;
        }
        extra.insert(name.to_string(), Value::String(value.to_string()));
    }
    if !extra.is_empty() {
        credential.insert("env".to_string(), Value::Object(extra));
    }
    auth.insert(id.to_string(), Value::Object(credential));
    write_object(&auth_file(home), &auth)
}

/// Remove a provider's stored credential.
///
/// Environment variables and `models.json` are untouched, exactly like
/// `pi auth logout`: this only forgets what pi stored.
pub fn logout(home: &Path, provider_id: &str) -> Result<bool> {
    let mut auth = read_object(&auth_file(home), 1 << 20)?;
    let removed = auth.remove(provider_id.trim()).is_some();
    if removed {
        write_object(&auth_file(home), &auth)?;
    }
    Ok(removed)
}

/// What a custom model accepts unless its declaration says otherwise.
///
/// Pi's `models.json` schema defaults a missing `input` to `["text"]`, which
/// silently turns every custom gateway model into a text-only one even when
/// the upstream model is multimodal. Agent platforms do not guess "no vision"
/// from silence: a model can see an image until it is explicitly declared
/// text-only. Custom entries therefore write both modalities by default.
pub fn default_model_input() -> Vec<String> {
    vec!["text".to_string(), "image".to_string()]
}

fn normalize_model_input(input: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in input {
        let normalized = value.trim().to_ascii_lowercase();
        if (normalized == "text" || normalized == "image") && !out.contains(&normalized) {
            out.push(normalized);
        }
    }
    if out.is_empty() {
        default_model_input()
    } else {
        out
    }
}

/// The `input` array a custom model entry in `models.json` carries.
fn ensure_model_input(item: &mut Map<String, Value>) -> bool {
    if item.contains_key("input") {
        return false;
    }
    item.insert(
        "input".to_string(),
        serde_json::to_value(default_model_input()).unwrap_or(Value::Null),
    );
    true
}

/// Pi's `models.json` schema falls back to 16384 output tokens when a custom
/// model omits `maxTokens`. That is far too small for a reasoning model on a
/// long turn: reasoning can consume the whole budget and the provider returns
/// an empty reply before any answer is emitted. Fill a safe output budget for
/// custom models that did not declare one, without overwriting explicit limits
/// or `modelOverrides`.
pub const DEFAULT_CUSTOM_MODEL_MAX_TOKENS: i64 = 65_536;
const CUSTOM_MODEL_CONTEXT_HEADROOM: i64 = 4_096;

/// A safe output budget for a custom model whose declaration did not carry one.
/// Cap it below the context window when the window is known so the request is
/// never impossible.
#[must_use]
pub fn default_custom_model_max_tokens(context_window: Option<i64>) -> i64 {
    match context_window.filter(|window| *window > 0) {
        Some(window) => DEFAULT_CUSTOM_MODEL_MAX_TOKENS
            .min((window - CUSTOM_MODEL_CONTEXT_HEADROOM).max(1)),
        None => DEFAULT_CUSTOM_MODEL_MAX_TOKENS,
    }
}

fn positive_i64(value: Option<&Value>) -> Option<i64> {
    value.and_then(Value::as_i64).filter(|value| *value > 0)
}

fn effective_context_window(
    item: &Map<String, Value>,
    correction: Option<&Value>,
) -> Option<i64> {
    correction
        .and_then(|value| positive_i64(value.get("contextWindow")))
        .or_else(|| positive_i64(item.get("contextWindow")))
}

fn has_effective_max_tokens(item: &Map<String, Value>, correction: Option<&Value>) -> bool {
    positive_i64(correction.and_then(|value| value.get("maxTokens"))).is_some()
        || positive_i64(item.get("maxTokens")).is_some()
}

fn ensure_custom_model_max_tokens(
    item: &mut Map<String, Value>,
    correction: Option<&Value>,
) -> bool {
    if has_effective_max_tokens(item, correction) {
        return false;
    }
    let window = effective_context_window(item, correction);
    item.insert(
        "maxTokens".to_string(),
        json!(default_custom_model_max_tokens(window)),
    );
    true
}

/// A model as the custom-provider form states it.
///
/// Usually just the id the reader typed. When a sync found the row, the numbers
/// it runs under come along, so the model is not entered blind: pi falls back to
/// 128k / 16k otherwise, and that window is wrong for most routes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeclaredModel {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(rename = "contextWindow", skip_serializing_if = "Option::is_none")]
    pub context_window: Option<i64>,
    #[serde(rename = "maxTokens", skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<i64>,
    /// `["text", "image"]` by default: never silently text-only.
    #[serde(default = "default_model_input")]
    pub input: Vec<String>,
}

impl DeclaredModel {
    /// An id on its own: what the field says before anything was probed.
    pub fn id_only(id: impl Into<String>) -> Self {
        DeclaredModel {
            id: id.into(),
            name: None,
            context_window: None,
            max_tokens: None,
            input: default_model_input(),
        }
    }
}

impl From<&str> for DeclaredModel {
    fn from(id: &str) -> Self {
        DeclaredModel::id_only(id)
    }
}

impl From<String> for DeclaredModel {
    fn from(id: String) -> Self {
        DeclaredModel::id_only(id)
    }
}

impl<'de> Deserialize<'de> for DeclaredModel {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        /// The page sends a bare string for a typed id and an object for a row a
        /// sync found; a third form would be one shape too many.
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Id(String),
            Row {
                id: String,
                #[serde(default)]
                name: Option<String>,
                #[serde(default, rename = "contextWindow")]
                context_window: Option<i64>,
                #[serde(default, rename = "maxTokens")]
                max_tokens: Option<i64>,
                #[serde(default)]
                input: Vec<String>,
            },
        }
        Ok(match Wire::deserialize(deserializer)? {
            Wire::Id(id) => DeclaredModel::id_only(id),
            Wire::Row {
                id,
                name,
                context_window,
                max_tokens,
                input,
            } => DeclaredModel {
                id,
                name,
                context_window,
                max_tokens,
                input: normalize_model_input(input),
            },
        })
    }
}

/// One custom provider as the form submits it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomProviderDraft {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub base_url: String,
    pub api: String,
    #[serde(default)]
    pub api_key: Option<String>,
    /// Ids, or ids with the numbers a sync reported. Both forms are accepted
    /// because the form's list is the same list either way.
    #[serde(default)]
    pub models: Vec<DeclaredModel>,
}

/// Create or replace a custom provider in `models.json`.
///
/// A provider pi already ships with is *not* replaced: it gets only its
/// `baseUrl` overridden, which is how pi routes a built-in provider through a
/// proxy without losing its model list or its authentication.
pub fn save_custom_provider(home: &Path, draft: &CustomProviderDraft) -> Result<()> {
    let id = draft.id.trim();
    if id.is_empty() {
        return Err(Error::Rejected("provider id must not be empty".into()));
    }
    if id.starts_with('.') || id.contains(char::is_whitespace) {
        return Err(Error::Rejected(format!(
            "provider id {id:?} must be a slug without spaces"
        )));
    }
    let base_url = draft.base_url.trim();
    let lowered = base_url.to_ascii_lowercase();
    if !(lowered.starts_with("https://") || lowered.starts_with("http://")) {
        return Err(Error::Rejected(format!(
            "endpoint {base_url:?} must be an http(s) URL"
        )));
    }
    let api = draft.api.trim();
    if api.is_empty() {
        return Err(Error::Rejected("API protocol must not be empty".into()));
    }
    let mut models: Vec<DeclaredModel> = Vec::new();
    for model in &draft.models {
        let id = model.id.trim();
        if id.is_empty() || models.iter().any(|seen| seen.id == id) {
            continue;
        }
        if id.contains(char::is_whitespace) {
            return Err(Error::Rejected(format!(
                "model id {id:?} must not contain whitespace"
            )));
        }
        for (name, value) in [
            ("context window", model.context_window),
            ("max tokens", model.max_tokens),
        ] {
            if let Some(value) = value
                && value <= 0
            {
                return Err(Error::Rejected(format!(
                    "{name} for {id:?} must be a positive number of tokens"
                )));
            }
        }
        if let (Some(window), Some(max)) = (model.context_window, model.max_tokens)
            && max > window
        {
            return Err(Error::Rejected(format!(
                "max tokens for {id:?} cannot be larger than the context window"
            )));
        }
        let name = model
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty() && *name != id)
            .map(str::to_string);
        models.push(DeclaredModel {
            id: id.to_string(),
            name,
            context_window: model.context_window,
            max_tokens: model.max_tokens,
            input: normalize_model_input(model.input.clone()),
        });
    }
    if models.is_empty() {
        return Err(Error::Rejected(
            "at least one model id is needed: pi lists providers through their models".into(),
        ));
    }

    let mut root = read_object(&models_file(home), 8 << 20)?;
    let providers = root
        .entry("providers".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !providers.is_object() {
        return Err(Error::Rejected(
            "models.json has a non-object \"providers\" entry; fix it first".into(),
        ));
    }
    let providers = providers.as_object_mut().expect("checked above");
    let is_builtin = spec(id).is_some();

    let entry = providers
        .entry(id.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        return Err(Error::Rejected(format!(
            "models.json provider {id:?} is not an object; fix it first"
        )));
    }
    let entry = entry.as_object_mut().expect("checked above");
    entry.insert("baseUrl".to_string(), Value::String(base_url.to_string()));

    if is_builtin {
        // Keep pi's models and auth: only the endpoint moves. Writing `models`
        // here would replace the built-in list with the one typed in the form.
        if let Some(name) = draft.name.as_deref().map(str::trim) {
            if !name.is_empty() {
                entry.insert("name".to_string(), Value::String(name.to_string()));
            }
        }
        return write_object(&models_file(home), &root);
    }

    entry.insert("api".to_string(), Value::String(api.to_string()));
    if let Some(key) = draft.api_key.as_deref().map(str::trim) {
        if !key.is_empty() {
            entry.insert("apiKey".to_string(), Value::String(key.to_string()));
        }
    }
    entry.insert(
        "models".to_string(),
        Value::Array(
            models
                .into_iter()
                .map(|model| serde_json::to_value(&model).unwrap_or(Value::Null))
                .collect(),
        ),
    );
    write_object(&models_file(home), &root)
}

/// One model's limits, as the limits editor submits them.
///
/// Every field is a correction in the layer pi reads, so `None`/empty means
/// "remove what was written before" rather than "store a blank".
#[derive(Debug, Clone, Default)]
pub struct ModelLimits {
    pub context_window: Option<i64>,
    pub max_tokens: Option<i64>,
    /// Ticked "supports thinking".
    pub reasoning: bool,
    /// Ladder the model should offer, in pi's order (`off` … `max`).
    pub thinking_levels: Vec<String>,
    /// Tokens reserved for the prompt and the answer before compaction fires.
    pub reserve_tokens: Option<i64>,
    /// Recent tokens compaction keeps verbatim.
    pub keep_recent_tokens: Option<i64>,
}

/// Set what one model runs under: its window, its output budget, its reasoning
/// ladder and its compaction budget.
///
/// The first two are what pi's own context management reads: it compacts
/// automatically at `contextWindow - reserve`, and the page's gauge divides by
/// the same window. A provider entry that declares a million-token window while
/// the upstream route really serves 64k makes both silently wrong — the gauge
/// reads five percent, compaction never fires, and the provider cuts the stream
/// mid-answer. `None` removes a number, so a wrong value can be taken out again.
///
/// The numbers and the ladder go to `modelOverrides`, not to the `models` entry.
/// Overrides are the topmost layer pi composes, and they are the only layer that
/// exists for a provider pi ships with — the interesting case, because that list
/// lives in pi's code and a `models` array here would replace it wholesale.
/// Writing one model's limits must not change which models a provider offers.
/// `reasoning` and `thinkingLevelMap` are override keys too (`ModelOverrideSchema`),
/// and `applyModelOverride` merges them over the model, so one layer covers both
/// kinds of provider.
///
/// The compaction budget is a different file: pi keeps it in `settings.json`
/// under `compaction.modelOverrides["<provider>/<model>"]`. Both files are read
/// back by [`snapshot`], so the editor shows exactly what the runtime will use.
pub fn set_model_limits(
    home: &Path,
    provider_id: &str,
    model_id: &str,
    limits: &ModelLimits,
) -> Result<()> {
    let context_window = limits.context_window;
    let max_tokens = limits.max_tokens;
    for (name, value) in [
        ("context window", context_window),
        ("max tokens", max_tokens),
    ] {
        if let Some(value) = value
            && value <= 0
        {
            return Err(Error::Rejected(format!(
                "{name} must be a positive number of tokens"
            )));
        }
    }
    for (name, value) in [
        ("compaction reserve", limits.reserve_tokens),
        ("compaction keep-recent", limits.keep_recent_tokens),
    ] {
        if let Some(value) = value
            && value < 0
        {
            return Err(Error::Rejected(format!(
                "{name} must not be negative"
            )));
        }
    }
    if let (Some(window), Some(max)) = (context_window, max_tokens)
        && max > window
    {
        return Err(Error::Rejected(
            "max tokens cannot be larger than the context window".into(),
        ));
    }
    let provider_id = provider_id.trim();
    let model_id = model_id.trim();
    if provider_id.is_empty() {
        return Err(Error::Rejected("provider id must not be empty".into()));
    }
    if model_id.is_empty() {
        return Err(Error::Rejected("model id must not be empty".into()));
    }
    // Only rungs pi has exist. A value from a newer pi build is dropped rather
    // than rejected: a stale tick must not make the whole save fail.
    let mut selected: Vec<&str> = Vec::new();
    for level in &limits.thinking_levels {
        let level = level.trim();
        if !PI_THINKING_LEVELS.contains(&level) || selected.contains(&level) {
            continue;
        }
        selected.push(level);
    }
    if limits.reasoning && selected.is_empty() {
        return Err(Error::Rejected(
            "a thinking model needs at least one thinking level".into(),
        ));
    }

    let mut root = read_object(&models_file(home), 8 << 20)?;
    let providers = root
        .entry("providers".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !providers.is_object() {
        return Err(Error::Rejected(
            "models.json has a non-object \"providers\" entry; fix it first".into(),
        ));
    }
    let providers = providers.as_object_mut().expect("checked above");
    let builtin = spec(provider_id).is_some();
    if !builtin && !providers.contains_key(provider_id) {
        return Err(Error::Rejected(format!(
            "provider {provider_id:?} is not declared in models.json"
        )));
    }

    // A model a provider declares is the only one its entry can be about. A
    // built-in provider's list is not here to check against, and pi ignores an
    // override for an id it does not have, so any id is allowed there.
    let declared: Option<Vec<String>> = providers
        .get(provider_id)
        .and_then(|entry| entry.get("models"))
        .and_then(Value::as_array)
        .map(|models| {
            models
                .iter()
                .filter_map(|item| {
                    item.get("id")
                        .and_then(Value::as_str)
                        .or_else(|| item.as_str())
                        .map(str::to_string)
                })
                .collect()
        });
    if let Some(declared) = declared.as_ref()
        && !declared.is_empty()
        && !declared.iter().any(|id| id == model_id)
    {
        return Err(Error::Rejected(format!(
            "model {model_id:?} is not declared by provider {provider_id:?}"
        )));
    }
    // The entry's own declaration, and the correction already on top of it.
    let declared_entry = providers
        .get(provider_id)
        .and_then(|entry| entry.get("models"))
        .and_then(Value::as_array)
        .and_then(|models| {
            models
                .iter()
                .find(|item| {
                    item.get("id")
                        .and_then(Value::as_str)
                        .or_else(|| item.as_str())
                        == Some(model_id)
                })
                .cloned()
        });
    let current = providers
        .get(provider_id)
        .and_then(|entry| entry.get("modelOverrides"))
        .and_then(Value::as_object)
        .and_then(|overrides| overrides.get(model_id))
        .cloned();
    // An unchecked box is not a declaration. Only a model that already says
    // something about reasoning may be told `false`: writing it for a model pi
    // itself ships as a thinking model would switch its thinking off as a side
    // effect of saving a window.
    let writes_thinking = limits.reasoning
        || merged_declaration(declared_entry.as_ref(), current.as_ref())
            .get("reasoning")
            .is_some();
    // Every rung is written, ticked or not. pi merges this map over the model's
    // own one, so a rung that is simply left out keeps whatever the provider
    // declared — `null` is the only way to remove it. `xhigh`/`max` also only
    // exist in pi's ladder when the map names them.
    let mut thinking_map = Map::new();
    for level in PI_THINKING_LEVELS {
        let value = if selected.contains(&level) {
            Value::String(level.to_string())
        } else {
            Value::Null
        };
        thinking_map.insert(level.to_string(), value);
    }

    let entry = providers
        .entry(provider_id.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        return Err(Error::Rejected(format!(
            "models.json provider {provider_id:?} is not an object; fix it first"
        )));
    }
    let entry = entry.as_object_mut().expect("checked above");
    let overrides = entry
        .entry("modelOverrides".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !overrides.is_object() {
        return Err(Error::Rejected(format!(
            "models.json provider {provider_id:?} has a non-object \"modelOverrides\"; fix it first"
        )));
    }
    let overrides = overrides.as_object_mut().expect("checked above");
    let correction = overrides
        .entry(model_id.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !correction.is_object() {
        *correction = Value::Object(Map::new());
    }
    let correction = correction.as_object_mut().expect("made an object above");
    for (key, value) in [
        ("contextWindow", context_window),
        ("maxTokens", max_tokens),
    ] {
        match value {
            Some(value) => {
                correction.insert(key.to_string(), json!(value));
            }
            None => {
                correction.remove(key);
            }
        }
    }
    if writes_thinking {
        correction.insert("reasoning".to_string(), json!(limits.reasoning));
        correction.insert("thinkingLevelMap".to_string(), Value::Object(thinking_map));
    }
    if correction.is_empty() {
        overrides.remove(model_id);
    }
    // An entry nothing is left of would be an empty object in `models.json`, and
    // pi refuses a provider that specifies none of its keys — so clearing the
    // last number has to clear the scaffolding with it.
    if overrides.is_empty() {
        entry.remove("modelOverrides");
    }
    if entry.is_empty() {
        providers.remove(provider_id);
    }
    write_object(&models_file(home), &root)?;

    write_compaction_budget(
        &settings_file(home),
        &format!("{provider_id}/{model_id}"),
        limits.reserve_tokens,
        limits.keep_recent_tokens,
    )
}

/// Write (or clear) one model's compaction budget in pi's `settings.json`.
///
/// Keyed by the exact `"provider/model"` string pi validates against, and
/// read-modify-write like every other writer here: the file also holds the skill
/// list, the device id and the global switches, and a save from this page must
/// not disturb any of them. Clearing both numbers removes the model's key, and
/// the empty objects it leaves behind, so nothing pi has to parse later is left
/// saying nothing.
fn write_compaction_budget(
    path: &Path,
    key: &str,
    reserve_tokens: Option<i64>,
    keep_recent_tokens: Option<i64>,
) -> Result<()> {
    let clearing = reserve_tokens.is_none() && keep_recent_tokens.is_none();
    let mut settings = read_object(path, 1 << 20)?;
    if clearing
        && !settings
            .get("compaction")
            .and_then(Value::as_object)
            .is_some_and(|compaction| compaction.contains_key("modelOverrides"))
    {
        // Nothing stored and nothing to clear: creating the file (or the key)
        // just to hold an empty object would be a lie about what is configured.
        return Ok(());
    }
    let compaction = settings
        .entry("compaction".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !compaction.is_object() {
        return Err(Error::Rejected(
            "settings.json has a non-object \"compaction\" entry; fix it first".into(),
        ));
    }
    let compaction = compaction.as_object_mut().expect("checked above");
    let overrides = compaction
        .entry("modelOverrides".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !overrides.is_object() {
        return Err(Error::Rejected(
            "settings.json has a non-object \"compaction.modelOverrides\"; fix it first".into(),
        ));
    }
    let overrides = overrides.as_object_mut().expect("checked above");
    if clearing {
        overrides.remove(key);
    } else {
        let budget = overrides
            .entry(key.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !budget.is_object() {
            *budget = Value::Object(Map::new());
        }
        let budget = budget.as_object_mut().expect("made an object above");
        for (name, value) in [
            ("reserveTokens", reserve_tokens),
            ("keepRecentTokens", keep_recent_tokens),
        ] {
            match value {
                Some(value) => {
                    budget.insert(name.to_string(), json!(value));
                }
                None => {
                    budget.remove(name);
                }
            }
        }
        if budget.is_empty() {
            overrides.remove(key);
        }
    }
    let overrides_empty = overrides.is_empty();
    if overrides_empty {
        compaction.remove("modelOverrides");
    }
    let compaction_empty = compaction.is_empty();
    if compaction_empty {
        settings.remove("compaction");
    }
    write_object(path, &settings)
}

/// Where a custom provider points and what it authenticates with.
pub struct CustomTarget {
    pub base_url: String,
    pub api: String,
    pub api_key: Option<String>,
}

/// The endpoint and credential of a `models.json` provider.
///
/// The key never leaves the host: the page may ask for a model list, but the
/// request that needs the secret is made here.
pub fn custom_target(home: &Path, provider_id: &str) -> Option<CustomTarget> {
    let root = read_object(&models_file(home), 8 << 20).ok()?;
    let entry = root.get("providers")?.get(provider_id)?;
    let base_url = entry.get("baseUrl").and_then(Value::as_str)?.trim();
    if base_url.is_empty() {
        return None;
    }
    Some(CustomTarget {
        base_url: base_url.to_string(),
        api: entry
            .get("api")
            .and_then(Value::as_str)
            .unwrap_or("openai-completions")
            .to_string(),
        api_key: entry
            .get("apiKey")
            .or_else(|| entry.get("api_key"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
    })
}

/// One model a sync wants a custom provider's `models.json` entry to carry.
///
/// The numbers are the point: a `models.json` model without a window runs under
/// pi's fallback (128k / 16k), and a gateway that really serves 32k then cuts
/// every long turn while the page's gauge still reads a quarter full.
#[derive(Debug, Clone, Default)]
pub struct CustomModel {
    pub id: String,
    pub name: Option<String>,
    pub context_window: Option<i64>,
    pub max_tokens: Option<i64>,
    /// Reasoning rungs the source published, in pi's order. Empty means the
    /// source said nothing, which must leave a stored ladder alone.
    pub thinking_levels: Vec<String>,
}

/// Write the reasoning declaration a sync reported onto one `models.json` entry.
///
/// A sync that only carried numbers left the composer offering pi's default
/// ladder for a gateway that had published a narrower one. The map explicitly
/// nulls every rung the source did not advertise, because pi treats a missing
/// key as supported; `off` is left out on purpose, since "no reasoning" is
/// always available. Returns whether anything was written.
fn apply_thinking_levels(item: &mut Map<String, Value>, levels: &[String]) -> bool {
    let supported: Vec<&str> = PI_THINKING_LEVELS
        .iter()
        .filter(|level| {
            **level != "off"
                && levels
                    .iter()
                    .any(|name| name.trim().eq_ignore_ascii_case(level))
        })
        .copied()
        .collect();
    let declared_off = levels.iter().any(|name| name.trim().eq_ignore_ascii_case("off"));
    if supported.is_empty() && !declared_off {
        return false;
    }
    // An explicit `off` with no other rung is a reasoning-off declaration.
    if supported.is_empty() {
        item.insert("reasoning".to_string(), Value::Bool(false));
        item.remove("thinkingLevelMap");
        return true;
    }
    item.insert("reasoning".to_string(), Value::Bool(true));
    let mut map = Map::new();
    for level in PI_THINKING_LEVELS.iter().filter(|level| **level != "off") {
        let value = if supported.contains(level) {
            Value::String((*level).to_string())
        } else {
            Value::Null
        };
        map.insert((*level).to_string(), value);
    }
    item.insert("thinkingLevelMap".to_string(), Value::Object(map));
    true
}

/// Append model ids to a custom provider's `models.json` entry, and refresh the
/// limits of the ids that are already there.
///
/// A provider is listed by its models, so "sync" on a custom endpoint is a write
/// to the file pi reads — unlike a built-in provider, whose list pi already
/// knows and where the catalog is the only place a sync can land. Existing ids
/// keep their position, name and extra fields. The numbers and reasoning ladder
/// the source now reports replace what the entry declares, because that is what
/// a second sync is for; a number the reader corrected by hand lives in
/// `modelOverrides`, which pi composes on top and this function never touches.
pub fn add_custom_provider_models(
    home: &Path,
    provider_id: &str,
    rows: &[CustomModel],
) -> Result<usize> {
    if spec(provider_id).is_some() {
        return Err(Error::Rejected(format!(
            "{provider_id:?} is a built-in provider; its models come from pi's catalogue"
        )));
    }
    let path = models_file(home);
    let mut root = read_object(&path, 8 << 20)?;
    let providers = root
        .get_mut("providers")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| Error::Rejected("models.json has no providers entry".into()))?;
    let entry = providers
        .get_mut(provider_id)
        .and_then(Value::as_object_mut)
        .ok_or_else(|| Error::NotFound(format!("custom provider {provider_id:?}")))?;
    if !entry.contains_key("models") {
        entry.insert("models".to_string(), Value::Array(Vec::new()));
    }
    let models = entry
        .get_mut("models")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| Error::Rejected(format!("{provider_id:?} has a non-array models entry")))?;
    let mut added = 0usize;
    let mut touched = false;
    for row in rows {
        let id = row.id.trim();
        if id.is_empty() {
            continue;
        }
        let position = models
            .iter()
            .position(|item| item.get("id").and_then(Value::as_str) == Some(id));
        let Some(index) = position else {
            let mut item = Map::new();
            item.insert("id".to_string(), Value::String(id.to_string()));
            if let Some(name) = row.name.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
                if name != id {
                    item.insert("name".to_string(), Value::String(name.to_string()));
                }
            }
            item.insert(
                "input".to_string(),
                serde_json::to_value(default_model_input()).unwrap_or(Value::Null),
            );
            for (key, value) in [
                ("contextWindow", row.context_window),
                ("maxTokens", row.max_tokens),
            ] {
                if let Some(value) = value.filter(|value| *value > 0) {
                    item.insert(key.to_string(), json!(value));
                }
            }
            apply_thinking_levels(&mut item, &row.thinking_levels);
            models.push(Value::Object(item));
            added += 1;
            continue;
        };
        let item = &mut models[index];
        if !item.is_object() {
            // A bare string entry carries the id only; the numbers have nowhere
            // to go beside it.
            *item = json!({ "id": id });
            touched = true;
        }
        let item = item.as_object_mut().expect("made an object above");
        if ensure_model_input(item) {
            touched = true;
        }
        for (key, value) in [
            ("contextWindow", row.context_window),
            ("maxTokens", row.max_tokens),
        ] {
            let Some(value) = value.filter(|value| *value > 0) else { continue };
            if item.get(key).and_then(Value::as_i64) == Some(value) {
                continue;
            }
            item.insert(key.to_string(), json!(value));
            touched = true;
        }
        if apply_thinking_levels(item, &row.thinking_levels) {
            touched = true;
        }
    }
    if added > 0 || touched {
        write_object(&path, &root)?;
    }
    Ok(added)
}

/// Backfill a safe output budget on custom models that omit `maxTokens`.
///
/// Pi's schema silently uses 16384 when the field is missing; a reasoning model
/// can spend that whole ceiling thinking and return an empty reply. Existing
/// explicit declarations and `modelOverrides.maxTokens` are kept untouched.
/// Bare-string legacy entries are upgraded to objects so they can carry the
/// budget (and the multimodal input default).
pub fn ensure_custom_models_runtime_limits(home: &Path) -> Result<usize> {
    let path = models_file(home);
    if !path.exists() {
        return Ok(0);
    }
    let mut root = read_object(&path, 8 << 20)?;
    let Some(providers) = root.get_mut("providers").and_then(Value::as_object_mut) else {
        return Ok(0);
    };
    let mut updated = 0usize;
    for (provider_id, provider) in providers.iter_mut() {
        if spec(provider_id).is_some() {
            continue;
        }
        let Some(provider_object) = provider.as_object_mut() else {
            continue;
        };
        let corrections = provider_object
            .get("modelOverrides")
            .and_then(Value::as_object)
            .cloned();
        let Some(models) = provider_object.get_mut("models").and_then(Value::as_array_mut) else {
            continue;
        };
        for item in models.iter_mut() {
            match item {
                Value::String(raw) => {
                    let id = raw.trim();
                    if id.is_empty() {
                        continue;
                    }
                    let correction = corrections.as_ref().and_then(|map| map.get(id));
                    let mut object = Map::new();
                    object.insert("id".to_string(), Value::String(id.to_string()));
                    object.insert(
                        "input".to_string(),
                        serde_json::to_value(default_model_input()).unwrap_or(Value::Null),
                    );
                    ensure_custom_model_max_tokens(&mut object, correction);
                    *item = Value::Object(object);
                    updated += 1;
                }
                Value::Object(object) => {
                    let id = object
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|id| !id.is_empty());
                    let correction =
                        id.and_then(|id| corrections.as_ref().and_then(|map| map.get(id)));
                    if ensure_custom_model_max_tokens(object, correction) {
                        updated += 1;
                    }
                }
                _ => {}
            }
        }
    }
    if updated > 0 {
        write_object(&path, &root)?;
    }
    Ok(updated)
}

/// Backfill `input: ["text", "image"]` on custom model entries that omit it.
///
/// Older builds wrote custom `models.json` entries with only an id and the
/// token numbers. Pi reads a missing `input` as `["text"]`, so those models
/// were treated as unable to see images even when the upstream model was
/// multimodal. Entries that explicitly declare `input` are left untouched:
/// this is a default for silence, not an override of a deliberate choice.
pub fn ensure_custom_models_image_input(home: &Path) -> Result<usize> {
    let path = models_file(home);
    if !path.exists() {
        return Ok(0);
    }
    let mut root = read_object(&path, 8 << 20)?;
    let Some(providers) = root.get_mut("providers").and_then(Value::as_object_mut) else {
        return Ok(0);
    };
    let mut updated = 0usize;
    for (provider_id, provider) in providers.iter_mut() {
        if spec(provider_id).is_some() {
            continue;
        }
        let Some(models) = provider.get_mut("models").and_then(Value::as_array_mut) else {
            continue;
        };
        for item in models {
            if let Some(object) = item.as_object_mut()
                && ensure_model_input(object)
            {
                updated += 1;
            }
        }
    }
    if updated > 0 {
        write_object(&path, &root)?;
    }
    Ok(updated)
}

/// Remove a custom provider from `models.json`.
///
/// A built-in id is rejected: deleting pi's own provider entry would be a lie
/// about what pi supports. Use [`logout`] to drop its credential instead.
pub fn remove_custom_provider(home: &Path, provider_id: &str) -> Result<bool> {
    if spec(provider_id).is_some() {
        return Err(Error::Rejected(format!(
            "{provider_id:?} is a built-in provider; log out of it instead"
        )));
    }
    let mut root = read_object(&models_file(home), 8 << 20)?;
    let Some(providers) = root.get_mut("providers").and_then(Value::as_object_mut) else {
        return Ok(false);
    };
    let removed = providers.remove(provider_id).is_some();
    if removed {
        write_object(&models_file(home), &root)?;
    }
    Ok(removed)
}

/// Which providers pi would report as signed in, for callers that only need
/// the set of ids (the runtime status probe).
///
/// `home` is the *user* home; which agent directory that maps to is decided by
/// [`config_dir`]. A caller that already knows the agent directory (the bundled
/// runtime) uses [`signed_in_at`] so it cannot read a different store than the
/// pi it is about to start.
pub fn signed_in(home: &Path) -> Vec<String> {
    signed_in_at(&config_dir(home))
}

/// Same question, asked of one agent directory.
pub fn signed_in_at(agent_dir: &Path) -> Vec<String> {
    let mut ids: Vec<String> = read_object(&agent_dir.join("auth.json"), 1 << 20)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, value)| {
            value
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind == "api_key" || kind == "oauth")
        })
        .map(|(id, _)| id)
        .collect();
    let configured = read_object(&agent_dir.join("models.json"), 8 << 20).unwrap_or_default();
    if let Some(providers) = configured.get("providers").and_then(Value::as_object) {
        for (id, entry) in providers {
            let has_key = entry
                .get("apiKey")
                .or_else(|| entry.get("api_key"))
                .and_then(Value::as_str)
                .is_some_and(|key| !key.trim().is_empty());
            if has_key && !ids.contains(id) {
                ids.push(id.clone());
            }
        }
    }
    ids.sort();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Keep this suite off the live `~/.pi` agent directory.
    ///
    /// `config_dir` honours `PI_CODING_AGENT_DIR`, and a Pi-hosted agent session
    /// exports exactly that. Running these tests from one therefore wrote their
    /// fixtures over the developer's real `models.json` and `auth.json` — a
    /// shadow copy of a home directory proved it. Every test works on a scratch
    /// home, so the variable is removed once, before the first store call.
    fn isolate_agent_dir() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            // SAFETY (edition 2024): the removal happens before the first store
            // call in this binary, and no test here needs the variable.
            unsafe { std::env::remove_var("PI_CODING_AGENT_DIR") };
        });
    }

    /// A scratch home, held together with the agent-dir lock.
    ///
    /// The lock is held for the whole test, not just for this call: moving
    /// `PI_CODING_AGENT_DIR` is only safe while no other test in the binary is
    /// reading or writing it, and the MCP suite moves the very same variable.
    /// `Deref`/`AsRef` keep every existing `&home` working unchanged.
    struct Home {
        path: PathBuf,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl std::ops::Deref for Home {
        type Target = PathBuf;

        fn deref(&self) -> &PathBuf {
            &self.path
        }
    }

    impl AsRef<Path> for Home {
        fn as_ref(&self) -> &Path {
            &self.path
        }
    }

    /// One model's limits as the page sees them, composed from both files.
    fn limits_row_of(home: &Home, provider_id: &str, model_id: &str) -> ProviderModelLimits {
        snapshot(home)
            .accounts
            .into_iter()
            .find(|account| account.id == provider_id)
            .unwrap_or_else(|| panic!("{provider_id} row"))
            .model_limits
            .into_iter()
            .find(|limit| limit.id == model_id)
            .unwrap_or_else(|| panic!("{model_id} limits"))
    }

    fn scratch(name: &str) -> Home {
        let lock = crate::test_env::agent_dir();
        isolate_agent_dir();
        let dir = std::env::temp_dir().join(format!(
            "anvil-providers-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".pi/agent")).expect("scratch dir");
        // A louder failure than the alternative: silently writing the live
        // config is how the fixtures ended up in `~/.pi/agent`.
        assert!(
            config_dir(&dir).starts_with(&dir),
            "providers tests must stay inside their scratch home, got {:?}",
            config_dir(&dir)
        );
        Home {
            path: dir,
            _lock: lock,
        }
    }

    #[test]
    fn the_catalogue_covers_every_provider_pi_ships_without_duplicates() {
        assert_eq!(PROVIDERS.len(), 43, "pi 1.6 ships 43 chat providers");
        let mut ids: Vec<&str> = PROVIDERS.iter().map(|provider| provider.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), PROVIDERS.len(), "duplicate provider id");
        for provider in PROVIDERS {
            assert!(!provider.name.is_empty(), "{} has no name", provider.id);
            assert!(
                provider.supports_key || provider.oauth_label.is_some(),
                "{} would be unusable: no key and no sign-in",
                provider.id
            );
        }
        let oauth: Vec<&str> = PROVIDERS
            .iter()
            .filter(|provider| provider.oauth_label.is_some())
            .map(|provider| provider.id)
            .collect();
        for expected in [
            "anthropic",
            "github-copilot",
            "openai",
            "openai-codex",
            "openrouter",
            "xai",
        ] {
            assert!(oauth.contains(&expected), "{expected} should sign in");
        }
    }

    #[test]
    fn a_custom_provider_gains_the_models_the_sync_found() {
        let home = scratch("custom-models");
        save_custom_provider(
            &home,
            &CustomProviderDraft {
                id: "gw".into(),
                name: None,
                base_url: "https://gw.example.com/v1".into(),
                api: "openai-completions".into(),
                api_key: Some("sk-local".into()),
                models: vec!["alpha".into()],
            },
        )
        .expect("save custom provider");

        let added = add_custom_provider_models(
            &home,
            "gw",
            &[
                CustomModel {
                    id: "beta".into(),
                    // The sync now carries what the gateway says about each id.
                    name: Some("Beta".into()),
                    context_window: Some(65_536),
                    max_tokens: Some(8_192),
                    ..CustomModel::default()
                },
                CustomModel {
                    id: "alpha".into(),
                    context_window: Some(32_768),
                    ..CustomModel::default()
                },
                CustomModel {
                    id: "  ".into(),
                    ..CustomModel::default()
                },
            ],
        )
        .expect("append models");
        assert_eq!(added, 1, "only the new id is a change");

        let snapshot = snapshot(&home);
        let row = snapshot
            .accounts
            .iter()
            .find(|account| account.id == "gw")
            .expect("custom row");
        assert_eq!(row.models, vec!["alpha", "beta"], "order is kept, nothing duplicated");
        // The endpoint and key the provider already had must survive the edit.
        assert_eq!(row.base_url.as_deref(), Some("https://gw.example.com/v1"));
        assert_eq!(row.credential.as_deref(), Some("api_key"));

        // A built-in provider is listed by pi itself; appending here would be a
        // second, contradicting answer to the same question.
        let refused = add_custom_provider_models(
            &home,
            "anthropic",
            &[CustomModel {
                id: "x".into(),
                ..CustomModel::default()
            }],
        )
        .expect_err("built-in provider");
        assert_eq!(refused.code(), "rejected");
        let _ = fs::remove_dir_all(&home);
    }

    /// A model configured by an older build is a bare id in `models.json`. The
    /// next sync has to refresh that entry, not report "already added" and walk
    /// away: `contextWindow`, `maxTokens` and the reasoning ladder are exactly
    /// what the old install never had.
    #[test]
    fn a_second_sync_refreshes_the_limits_of_an_existing_model() {
        let home = scratch("custom-refresh");
        save_custom_provider(
            &home,
            &CustomProviderDraft {
                id: "gw".into(),
                name: None,
                base_url: "https://gw.example.com/v1".into(),
                api: "openai-completions".into(),
                api_key: None,
                models: vec!["alpha".into()],
            },
        )
        .expect("save custom provider");

        add_custom_provider_models(
            &home,
            "gw",
            &[CustomModel {
                id: "alpha".into(),
                context_window: Some(500_000),
                max_tokens: Some(128_000),
                thinking_levels: vec![
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                    "xhigh".into(),
                    "max".into(),
                ],
                ..CustomModel::default()
            }],
        )
        .expect("refresh models");

        let raw: Value = serde_json::from_str(
            &fs::read_to_string(models_file(&home)).expect("read"),
        )
        .expect("json");
        let entry = &raw["providers"]["gw"]["models"][0];
        assert_eq!(entry["contextWindow"], 500_000);
        assert_eq!(entry["maxTokens"], 128_000);
        assert_eq!(entry["reasoning"], true);
        // Every rung the gateway did not name is removed explicitly: pi treats a
        // missing map key as supported, which would offer `minimal` again.
        assert_eq!(entry["thinkingLevelMap"]["minimal"], Value::Null);
        assert_eq!(entry["thinkingLevelMap"]["low"], "low");
        assert_eq!(entry["thinkingLevelMap"]["xhigh"], "xhigh");
        // What the catalog will then report: exactly the rungs the gateway
        // named, plus `off`, in pi's order.
        assert_eq!(
            declared_thinking_levels(&merged_declaration(Some(entry), None)),
            ["off", "low", "medium", "high", "xhigh", "max"]
        );

        let row = snapshot(&home)
            .accounts
            .into_iter()
            .find(|account| account.id == "gw")
            .expect("custom row");
        let alpha = row
            .model_limits
            .iter()
            .find(|limit| limit.id == "alpha")
            .expect("alpha limits");
        assert_eq!(alpha.context_window, Some(500_000));
        assert_eq!(
            alpha.thinking_levels,
            ["off", "low", "medium", "high", "xhigh", "max"]
        );
        let _ = fs::remove_dir_all(&home);
    }

    /// The two numbers pi's own context management reads. A provider entry that
    /// declares a million-token window while the route serves 64k is why a turn
    /// was cut mid-reasoning: the gauge read five percent, compaction never
    /// fired, and the provider ended the stream.
    #[test]
    fn model_limits_are_written_where_pi_reads_them() {
        let home = scratch("model-limits");
        save_custom_provider(
            &home,
            &CustomProviderDraft {
                id: "magpie".into(),
                name: None,
                base_url: "http://127.0.0.1:3425/v1".into(),
                api: "openai-completions".into(),
                api_key: Some("sk-local".into()),
                models: vec!["auto/deepseek-v4.1-flash".into()],
            },
        )
        .expect("save custom provider");

        set_model_limits(
            &home,
            "magpie",
            "auto/deepseek-v4.1-flash",
            &ModelLimits {
                context_window: Some(65_536),
                max_tokens: Some(32_768),
                ..ModelLimits::default()
            },
        )
        .expect("write limits");

        let raw: Value =
            serde_json::from_str(&fs::read_to_string(models_file(&home)).expect("read")).expect("json");
        let written = &raw["providers"]["magpie"]["modelOverrides"]["auto/deepseek-v4.1-flash"];
        assert_eq!(written["contextWindow"], 65_536);
        assert_eq!(written["maxTokens"], 32_768);
        // The model declaration itself is not rewritten: it says which models
        // exist, not what they cost.
        assert_eq!(raw["providers"]["magpie"]["models"][0]["id"], "auto/deepseek-v4.1-flash");
        assert!(raw["providers"]["magpie"]["models"][0]
            .get("contextWindow")
            .is_none());

        let row = snapshot(&home)
            .accounts
            .into_iter()
            .find(|account| account.id == "magpie")
            .expect("custom row");
        assert_eq!(
            row.model_limits,
            vec![ProviderModelLimits {
                id: "auto/deepseek-v4.1-flash".into(),
                context_window: Some(65_536),
                max_tokens: Some(32_768),
                overridden: true,
                // The entry never mentioned reasoning, so nothing is declared
                // and the editor starts with the box off.
                reasoning: false,
                thinking_levels: Vec::new(),
                reserve_tokens: None,
                keep_recent_tokens: None,
            }]
        );

        // A number can be taken back out: leaving a wrong window in place is how
        // this started.
        set_model_limits(
            &home,
            "magpie",
            "auto/deepseek-v4.1-flash",
            &ModelLimits {
                max_tokens: Some(16_384),
                ..ModelLimits::default()
            },
        )
        .expect("clear window");
        let raw: Value =
            serde_json::from_str(&fs::read_to_string(models_file(&home)).expect("read")).expect("json");
        let written = &raw["providers"]["magpie"]["modelOverrides"]["auto/deepseek-v4.1-flash"];
        assert!(written.get("contextWindow").is_none());
        assert_eq!(written["maxTokens"], 16_384);

        // Refusals: a negative number, an output budget above the window, an
        // unknown model.
        assert_eq!(
            set_model_limits(
                &home,
                "magpie",
                "auto/deepseek-v4.1-flash",
                &ModelLimits {
                    context_window: Some(0),
                    ..ModelLimits::default()
                }
            )
            .expect_err("zero window")
            .code(),
            "rejected"
        );
        assert!(set_model_limits(
            &home,
            "magpie",
            "auto/deepseek-v4.1-flash",
            &ModelLimits {
                context_window: Some(8_000),
                max_tokens: Some(9_000),
                ..ModelLimits::default()
            }
        )
        .is_err());
        assert!(set_model_limits(
            &home,
            "magpie",
            "nope",
            &ModelLimits {
                context_window: Some(8_000),
                ..ModelLimits::default()
            }
        )
        .is_err());
        assert!(set_model_limits(
            &home,
            "absent",
            "auto/deepseek-v4.1-flash",
            &ModelLimits {
                context_window: Some(8_000),
                ..ModelLimits::default()
            }
        )
        .is_err());
        let _ = fs::remove_dir_all(&home);
    }

    /// A provider pi ships with has no `models.json` entry of its own, so the
    /// only place a corrected window can live is `modelOverrides` — and the
    /// entry that has to be created for it must be complete enough that pi does
    /// not refuse the provider, then disappear again when the last number goes.
    #[test]
    fn a_builtin_providers_limits_are_an_override_entry() {
        let home = scratch("builtin-limits");
        assert!(snapshot(&home)
            .accounts
            .iter()
            .find(|account| account.id == "anthropic")
            .expect("builtin row")
            .model_limits
            .is_empty());

        set_model_limits(
            &home,
            "anthropic",
            "claude-sonnet-4-5",
            &ModelLimits {
                context_window: Some(200_000),
                max_tokens: Some(64_000),
                ..ModelLimits::default()
            },
        )
        .expect("write limits for a built-in provider");

        let raw: Value =
            serde_json::from_str(&fs::read_to_string(models_file(&home)).expect("read")).expect("json");
        let entry = &raw["providers"]["anthropic"];
        assert!(
            entry.get("models").is_none(),
            "a models array here would replace pi's own list"
        );
        assert_eq!(entry["modelOverrides"]["claude-sonnet-4-5"]["contextWindow"], 200_000);

        let row = snapshot(&home)
            .accounts
            .into_iter()
            .find(|account| account.id == "anthropic")
            .expect("builtin row");
        assert_eq!(
            row.model_limits,
            vec![ProviderModelLimits {
                id: "claude-sonnet-4-5".into(),
                context_window: Some(200_000),
                max_tokens: Some(64_000),
                overridden: true,
                reasoning: false,
                thinking_levels: Vec::new(),
                reserve_tokens: None,
                keep_recent_tokens: None,
            }]
        );

        // Clearing both numbers leaves nothing behind: an empty provider object
        // is a provider pi rejects outright.
        set_model_limits(
            &home,
            "anthropic",
            "claude-sonnet-4-5",
            &ModelLimits::default(),
        )
        .expect("clear limits");
        let raw: Value =
            serde_json::from_str(&fs::read_to_string(models_file(&home)).expect("read")).expect("json");
        assert!(
            raw["providers"].get("anthropic").is_none(),
            "the scaffolding goes with the last number: {raw}"
        );
        let _ = fs::remove_dir_all(&home);
    }

    /// Pi keeps a model's limits in two files, so the editor has to write both.
    ///
    /// Window, output budget and reasoning ladder are `models.json` overrides
    /// (`applyModelOverride` merges `reasoning` and `thinkingLevelMap` too); the
    /// compaction budget is `settings.json`'s
    /// `compaction.modelOverrides["<provider>/<model>"]`. Both are read back by
    /// [`snapshot`], so a save that wrote one and not the other would leave the
    /// dialog disagreeing with the runtime — which is the bug this closes.
    #[test]
    fn the_limits_editor_writes_models_and_settings_together() {
        let home = scratch("limits-both-files");
        // The entry declares a million-token window; the route serves 64k. Every
        // other key in both files is there to prove the save does not clear it.
        fs::write(
            models_file(&home),
            json!({
                "providers": {
                    "magpie": {
                        "baseUrl": "http://127.0.0.1:3425/v1",
                        "api": "openai-completions",
                        "models": [{
                            "id": "auto/flash",
                            "reasoning": true,
                            "thinkingLevelMap": { "high": null, "max": "max_tokens_64k" },
                            "contextWindow": 1_000_000,
                            "maxTokens": 64_000
                        }]
                    },
                    "other": {
                        "baseUrl": "https://other.example.com/v1",
                        "api": "openai-completions",
                        "models": ["gpt"]
                    }
                }
            })
            .to_string(),
        )
        .expect("seed models");
        fs::write(
            settings_file(&home),
            json!({
                "defaultModel": "auto/flash",
                "skills": ["/data/skill"],
                "compaction": {
                    "enabled": false,
                    "modelOverrides": { "other/gpt": { "reserveTokens": 4096 } }
                }
            })
            .to_string(),
        )
        .expect("seed settings");

        // Before the save the editor already shows what pi composed: the entry's
        // window, and the ladder the entry's own map narrows to.
        let row = limits_row_of(&home, "magpie", "auto/flash");
        assert_eq!(row.context_window, Some(1_000_000));
        assert_eq!(row.max_tokens, Some(64_000));
        assert!(row.reasoning);
        assert_eq!(row.thinking_levels, ["off", "minimal", "low", "medium", "max"]);

        set_model_limits(
            &home,
            "magpie",
            "auto/flash",
            &ModelLimits {
                context_window: Some(65_536),
                max_tokens: Some(16_384),
                reasoning: true,
                // `high` and `max` unticked: they must stop being offered.
                thinking_levels: vec!["off".into(), "low".into()],
                reserve_tokens: Some(8_192),
                keep_recent_tokens: Some(20_000),
            },
        )
        .expect("write limits");

        let models: Value =
            serde_json::from_str(&fs::read_to_string(models_file(&home)).expect("read")).expect("json");
        let correction = &models["providers"]["magpie"]["modelOverrides"]["auto/flash"];
        assert_eq!(correction["contextWindow"], 65_536);
        assert_eq!(correction["maxTokens"], 16_384);
        assert_eq!(correction["reasoning"], true);
        // Every rung is written. pi merges this map over the model's own one, so
        // an omitted rung would keep the provider's value instead of clearing it.
        assert_eq!(
            correction["thinkingLevelMap"],
            json!({
                "off": "off",
                "minimal": null,
                "low": "low",
                "medium": null,
                "high": null,
                "xhigh": null,
                "max": null
            })
        );
        // The entry keeps its own declaration: overrides are the correction.
        assert_eq!(
            models["providers"]["magpie"]["models"][0]["contextWindow"],
            1_000_000
        );
        assert_eq!(models["providers"]["other"]["models"][0], "gpt");

        let settings: Value =
            serde_json::from_str(&fs::read_to_string(settings_file(&home)).expect("read"))
                .expect("json");
        assert_eq!(
            settings["compaction"]["modelOverrides"]["magpie/auto/flash"],
            json!({ "reserveTokens": 8_192, "keepRecentTokens": 20_000 })
        );
        // Everything else in the file is untouched.
        assert_eq!(settings["defaultModel"], "auto/flash");
        assert_eq!(settings["skills"][0], "/data/skill");
        assert_eq!(
            settings["compaction"]["enabled"], false,
            "the global switch is not what this dialog writes"
        );
        assert_eq!(
            settings["compaction"]["modelOverrides"]["other/gpt"]["reserveTokens"],
            4_096
        );

        // And the page reads back exactly what was written, from both files.
        let row = limits_row_of(&home, "magpie", "auto/flash");
        assert_eq!(row.context_window, Some(65_536));
        assert_eq!(row.max_tokens, Some(16_384));
        assert!(row.overridden, "a corrected row is not a declared one");
        assert!(row.reasoning);
        assert_eq!(row.thinking_levels, ["off", "low"]);
        assert_eq!(row.reserve_tokens, Some(8_192));
        assert_eq!(row.keep_recent_tokens, Some(20_000));

        // Clearing the budget leaves the other model's numbers and the global
        // switch alone.
        set_model_limits(
            &home,
            "magpie",
            "auto/flash",
            &ModelLimits {
                context_window: Some(65_536),
                reasoning: true,
                thinking_levels: vec!["off".into()],
                ..ModelLimits::default()
            },
        )
        .expect("clear budget");
        let settings: Value =
            serde_json::from_str(&fs::read_to_string(settings_file(&home)).expect("read"))
                .expect("json");
        assert!(
            settings["compaction"]["modelOverrides"]
                .get("magpie/auto/flash")
                .is_none(),
            "a cleared budget must not leave an empty entry: {settings}"
        );
        assert_eq!(
            settings["compaction"]["modelOverrides"]["other/gpt"]["reserveTokens"],
            4_096
        );
        let _ = fs::remove_dir_all(&home);
    }

    /// Saving a window must not switch thinking off.
    ///
    /// The editor's "supports thinking" box starts unchecked for a model that
    /// says nothing about reasoning, and pi ships built-in reasoning models that
    /// say nothing here (`models.json` is not where their definition lives). A
    /// save that took the unchecked box as a declaration would disable thinking
    /// on them as a side effect of correcting a window.
    #[test]
    fn saving_a_window_does_not_declare_a_model_non_reasoning() {
        let home = scratch("limits-reasoning-untouched");
        set_model_limits(
            &home,
            "anthropic",
            "claude-sonnet-4-5",
            &ModelLimits {
                context_window: Some(200_000),
                ..ModelLimits::default()
            },
        )
        .expect("write window");

        let models: Value =
            serde_json::from_str(&fs::read_to_string(models_file(&home)).expect("read")).expect("json");
        let correction = &models["providers"]["anthropic"]["modelOverrides"]["claude-sonnet-4-5"];
        assert_eq!(correction["contextWindow"], 200_000);
        assert!(
            correction.get("reasoning").is_none(),
            "nothing declared reasoning, so nothing may declare it off: {correction}"
        );
        assert!(correction.get("thinkingLevelMap").is_none());
        let _ = fs::remove_dir_all(&home);
    }

    /// A model that does declare reasoning can be narrowed, and the removal is
    /// written as `null` rather than by leaving the rung out.
    #[test]
    fn a_declared_ladder_can_be_narrowed_and_cleared() {
        let home = scratch("limits-ladder");
        save_custom_provider(
            &home,
            &CustomProviderDraft {
                id: "magpie".into(),
                name: None,
                base_url: "http://127.0.0.1:3425/v1".into(),
                api: "openai-completions".into(),
                api_key: None,
                models: vec!["auto/thinker".into()],
            },
        )
        .expect("save custom provider");
        let mut models: Value =
            serde_json::from_str(&fs::read_to_string(models_file(&home)).expect("read")).expect("json");
        models["providers"]["magpie"]["models"][0] = json!({
            "id": "auto/thinker",
            "reasoning": true,
            "contextWindow": 128_000
        });
        fs::write(models_file(&home), models.to_string()).expect("seed entry");

        set_model_limits(
            &home,
            "magpie",
            "auto/thinker",
            &ModelLimits {
                context_window: Some(128_000),
                reasoning: false,
                ..ModelLimits::default()
            },
        )
        .expect("declare off");

        let models: Value =
            serde_json::from_str(&fs::read_to_string(models_file(&home)).expect("read")).expect("json");
        let correction = &models["providers"]["magpie"]["modelOverrides"]["auto/thinker"];
        assert_eq!(correction["reasoning"], false);
        assert!(
            correction["thinkingLevelMap"]
                .as_object()
                .expect("map")
                .values()
                .all(Value::is_null),
            "declaring a model non-reasoning clears every rung: {correction}"
        );
        // The page then offers exactly the one level pi will accept.
        assert_eq!(
            limits_row_of(&home, "magpie", "auto/thinker").thinking_levels,
            ["off"]
        );

        // A thinking model with no rung selected is not a state pi can run.
        assert_eq!(
            set_model_limits(
                &home,
                "magpie",
                "auto/thinker",
                &ModelLimits {
                    context_window: Some(128_000),
                    reasoning: true,
                    thinking_levels: Vec::new(),
                    ..ModelLimits::default()
                }
            )
            .expect_err("no rung selected")
            .code(),
            "rejected"
        );
        let _ = fs::remove_dir_all(&home);
    }

    /// Clearing the last budget takes the scaffolding with it: pi validates
    /// `settings.json`, and an empty `compaction` object is a key nothing reads.
    #[test]
    fn clearing_the_last_budget_leaves_no_empty_scaffolding() {
        let home = scratch("limits-clear-binding");
        fs::write(
            settings_file(&home),
            json!({ "defaultProvider": "magpie", "compaction": { "enabled": true } }).to_string(),
        )
        .expect("seed settings");
        save_custom_provider(
            &home,
            &CustomProviderDraft {
                id: "magpie".into(),
                name: None,
                base_url: "http://127.0.0.1:3425/v1".into(),
                api: "openai-completions".into(),
                api_key: None,
                models: vec!["auto/flash".into()],
            },
        )
        .expect("save custom provider");

        set_model_limits(
            &home,
            "magpie",
            "auto/flash",
            &ModelLimits {
                reserve_tokens: Some(4_096),
                ..ModelLimits::default()
            },
        )
        .expect("write budget");
        let written: Value =
            serde_json::from_str(&fs::read_to_string(settings_file(&home)).expect("read"))
                .expect("json");
        assert_eq!(
            written["compaction"]["modelOverrides"]["magpie/auto/flash"]["reserveTokens"],
            4_096
        );
        set_model_limits(
            &home,
            "magpie",
            "auto/flash",
            &ModelLimits::default(),
        )
        .expect("clear budget");

        let settings: Value =
            serde_json::from_str(&fs::read_to_string(settings_file(&home)).expect("read"))
                .expect("json");
        assert!(
            settings["compaction"].get("modelOverrides").is_none(),
            "an empty modelOverrides object is left behind: {settings}"
        );
        assert_eq!(settings["defaultProvider"], "magpie");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_stored_key_reads_back_as_an_api_key_account() {
        let home = scratch("set-key");
        set_key(&home, "deepseek", "sk-abcdefgh1234", &[]).expect("store key");

        let snapshot = snapshot(&home);
        let row = snapshot
            .accounts
            .iter()
            .find(|account| account.id == "deepseek")
            .expect("deepseek row");
        assert_eq!(row.credential.as_deref(), Some("api_key"));
        assert_eq!(row.source, "builtin");
        assert_eq!(row.key_hint.as_deref(), Some("••••1234"));
        assert!(row.supports_key);

        // The file pi reads must have pi's shape, not ours.
        let raw: Value =
            serde_json::from_str(&fs::read_to_string(auth_file(&home)).expect("read")).expect("json");
        assert_eq!(raw["deepseek"]["type"], "api_key");
        assert_eq!(raw["deepseek"]["key"], "sk-abcdefgh1234");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn extra_fields_land_in_the_credential_env_where_pi_reads_them() {
        let home = scratch("extra-env");
        set_key(
            &home,
            "cloudflare-workers-ai",
            "cf-token-1234",
            &[
                ("CLOUDFLARE_ACCOUNT_ID".to_string(), "acc-1".to_string()),
                (" ".to_string(), "dropped".to_string()),
            ],
        )
        .expect("store key");
        let raw: Value =
            serde_json::from_str(&fs::read_to_string(auth_file(&home)).expect("read")).expect("json");
        assert_eq!(raw["cloudflare-workers-ai"]["env"]["CLOUDFLARE_ACCOUNT_ID"], "acc-1");
        assert_eq!(
            raw["cloudflare-workers-ai"]["env"]
                .as_object()
                .expect("env object")
                .len(),
            1,
            "an empty name must not be stored"
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_second_key_does_not_erase_the_first() {
        let home = scratch("two-keys");
        set_key(&home, "deepseek", "sk-first0000", &[]).expect("first");
        set_key(&home, "groq", "gsk-second0000", &[]).expect("second");
        let snapshot = snapshot(&home);
        for id in ["deepseek", "groq"] {
            let row = snapshot
                .accounts
                .iter()
                .find(|account| account.id == id)
                .unwrap_or_else(|| panic!("{id} row"));
            assert!(row.credential.is_some(), "{id} lost its credential");
        }
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn logout_removes_only_that_provider() {
        let home = scratch("logout");
        set_key(&home, "deepseek", "sk-aaaa1111", &[]).expect("first");
        set_key(&home, "groq", "gsk-bbbb2222", &[]).expect("second");
        assert!(logout(&home, "deepseek").expect("logout"));
        let snapshot = snapshot(&home);
        let deepseek = snapshot
            .accounts
            .iter()
            .find(|account| account.id == "deepseek")
            .expect("row");
        let groq = snapshot
            .accounts
            .iter()
            .find(|account| account.id == "groq")
            .expect("row");
        assert!(deepseek.credential.is_none());
        assert_eq!(groq.credential.as_deref(), Some("api_key"));
        assert!(!logout(&home, "deepseek").expect("second logout"));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn an_oauth_credential_is_reported_as_oauth_and_kept_verbatim() {
        let home = scratch("oauth");
        let auth = json!({
            "anthropic": {
                "type": "oauth",
                "refresh": "r",
                "access": "a",
                "expires": 1
            }
        });
        fs::write(auth_file(&home), auth.to_string()).expect("write auth");

        let snapshot = snapshot(&home);
        let row = snapshot
            .accounts
            .iter()
            .find(|account| account.id == "anthropic")
            .expect("row");
        assert_eq!(row.credential.as_deref(), Some("oauth"));
        assert!(row.key_hint.is_none(), "an OAuth token must not be echoed");

        // Storing a key for another provider must not touch the OAuth entry.
        set_key(&home, "groq", "gsk-cccc3333", &[]).expect("store");
        let raw: Value =
            serde_json::from_str(&fs::read_to_string(auth_file(&home)).expect("read")).expect("json");
        assert_eq!(raw["anthropic"]["type"], "oauth");
        assert_eq!(raw["anthropic"]["access"], "a");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn custom_models_without_max_tokens_get_a_safe_output_budget() {
        let home = scratch("model-max-tokens-backfill");
        fs::write(
            models_file(&home),
            json!({
                "providers": {
                    "magpie": {
                        "api": "openai-completions",
                        "models": [
                            { "id": "auto/deepseek", "contextWindow": 1_000_000, "reasoning": true },
                            { "id": "auto/explicit", "maxTokens": 16_384 },
                            { "id": "auto/small-window", "contextWindow": 32_000 },
                            "legacy-bare",
                            { "id": "auto/override", "contextWindow": 200_000 }
                        ],
                        "modelOverrides": {
                            "auto/override": { "maxTokens": 32_000 }
                        }
                    },
                    "anthropic": { "baseUrl": "https://proxy.example.com/v1" }
                }
            })
            .to_string(),
        )
        .expect("seed models");

        assert_eq!(
            ensure_custom_models_runtime_limits(&home).expect("migrate"),
            3,
            "deepseek, small-window and bare legacy entries need a budget; explicit and override do not"
        );
        let raw: Value = serde_json::from_str(
            &fs::read_to_string(models_file(&home)).expect("read"),
        )
        .expect("json");
        let models = raw["providers"]["magpie"]["models"]
            .as_array()
            .expect("models");
        assert_eq!(models[0]["maxTokens"], 65_536);
        assert_eq!(models[1]["maxTokens"], 16_384, "explicit budget is kept");
        assert_eq!(models[2]["maxTokens"], 27_904);
        assert_eq!(models[3]["id"], "legacy-bare");
        assert_eq!(models[3]["input"], json!(["text", "image"]));
        assert_eq!(models[3]["maxTokens"], 65_536);
        assert!(
            models[4].get("maxTokens").is_none(),
            "an explicit override is already the effective budget"
        );
        assert_eq!(
            ensure_custom_models_runtime_limits(&home).expect("idempotent"),
            0
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn existing_custom_models_get_image_input_without_overriding_explicit_text_only() {
        let home = scratch("model-input-backfill");
        fs::write(
            models_file(&home),
            json!({
                "providers": {
                    "magpie": {
                        "api": "openai-completions",
                        "models": [
                            { "id": "auto/multimodal" },
                            { "id": "auto/text-only", "input": ["text"] },
                            "bare-id"
                        ]
                    },
                    "anthropic": { "baseUrl": "https://proxy.example.com/v1" }
                }
            })
            .to_string(),
        )
        .expect("seed models");

        assert_eq!(ensure_custom_models_image_input(&home).expect("migrate"), 1);
        let raw: Value =
            serde_json::from_str(&fs::read_to_string(models_file(&home)).expect("read")).expect("json");
        let models = raw["providers"]["magpie"]["models"].as_array().expect("models");
        assert_eq!(models[0]["input"], json!(["text", "image"]));
        assert_eq!(models[1]["input"], json!(["text"]));
        assert_eq!(models[2], json!("bare-id"));
        // A second pass is a no-op and leave the explicit declaration alone.
        assert_eq!(ensure_custom_models_image_input(&home).expect("idempotent"), 0);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_custom_provider_is_written_in_pis_shape_and_listed_as_an_account() {
        let home = scratch("custom");
        save_custom_provider(
            &home,
            &CustomProviderDraft {
                id: "my-gateway".to_string(),
                name: Some("My Gateway".to_string()),
                base_url: "http://127.0.0.1:8080/v1".to_string(),
                api: "openai-completions".to_string(),
                api_key: Some("sk-local-9999".to_string()),
                models: vec![DeclaredModel::id_only("qwen3-coder"), DeclaredModel::id_only("qwen3-coder")],
            },
        )
        .expect("save custom");

        let raw: Value =
            serde_json::from_str(&fs::read_to_string(models_file(&home)).expect("read")).expect("json");
        assert_eq!(raw["providers"]["my-gateway"]["api"], "openai-completions");
        assert_eq!(
            raw["providers"]["my-gateway"]["baseUrl"],
            "http://127.0.0.1:8080/v1"
        );
        assert_eq!(
            raw["providers"]["my-gateway"]["models"]
                .as_array()
                .expect("models")
                .len(),
            1,
            "duplicate model ids collapse"
        );
        assert_eq!(
            raw["providers"]["my-gateway"]["models"][0]["input"],
            json!(["text", "image"]),
            "a custom model is image-capable unless it says otherwise"
        );

        let snapshot = snapshot(&home);
        let row = snapshot
            .accounts
            .iter()
            .find(|account| account.id == "my-gateway")
            .expect("custom row");
        assert_eq!(row.source, "custom");
        assert_eq!(row.credential.as_deref(), Some("api_key"));
        assert_eq!(row.models, vec!["qwen3-coder".to_string()]);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_synced_model_keeps_the_numbers_it_arrived_with() {
        let home = scratch("custom-numbers");
        save_custom_provider(
            &home,
            &CustomProviderDraft {
                id: "my-gateway".to_string(),
                name: None,
                base_url: "https://gateway.example/v1".to_string(),
                api: "openai-completions".to_string(),
                api_key: None,
                models: vec![
                    DeclaredModel {
                        id: "big".to_string(),
                        name: Some("Big".to_string()),
                        context_window: Some(1_000_000),
                        max_tokens: Some(64_000),
                        input: default_model_input(),
                    },
                    DeclaredModel::id_only("small"),
                ],
            },
        )
        .expect("save custom");

        let raw: Value =
            serde_json::from_str(&fs::read_to_string(models_file(&home)).expect("read")).expect("json");
        let models = raw["providers"]["my-gateway"]["models"]
            .as_array()
            .expect("models");
        assert_eq!(models[0]["id"], "big");
        assert_eq!(models[0]["name"], "Big");
        assert_eq!(models[0]["contextWindow"], 1_000_000);
        assert_eq!(models[0]["maxTokens"], 64_000);
        assert_eq!(
            models[1],
            json!({ "id": "small", "input": ["text", "image"] }),
            "a typed id keeps only its default modalities, with no numbers invented"
        );

        let snapshot = snapshot(&home);
        let row = snapshot
            .accounts
            .iter()
            .find(|account| account.id == "my-gateway")
            .expect("row");
        let limits = row
            .model_limits
            .iter()
            .find(|limit| limit.id == "big")
            .expect("limits");
        assert_eq!(limits.context_window, Some(1_000_000));
        assert_eq!(limits.max_tokens, Some(64_000));
        assert!(
            !limits.overridden,
            "the model declared these; nothing was corrected"
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_declared_window_that_cannot_hold_its_output_is_refused() {
        let home = scratch("custom-numbers-bad");
        let error = save_custom_provider(
            &home,
            &CustomProviderDraft {
                id: "my-gateway".to_string(),
                name: None,
                base_url: "https://gateway.example/v1".to_string(),
                api: "openai-completions".to_string(),
                api_key: None,
                models: vec![DeclaredModel {
                    id: "m".to_string(),
                    name: None,
                    context_window: Some(8_000),
                    max_tokens: Some(64_000),
                    input: default_model_input(),
                }],
            },
        )
        .expect_err("refused");
        assert!(
            error.to_string().contains("cannot be larger"),
            "got {error}"
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_builtin_provider_only_gets_its_base_url_overridden() {
        let home = scratch("builtin-override");
        fs::write(
            models_file(&home),
            json!({
                "providers": {
                    "anthropic": { "baseUrl": "https://proxy.example.com/v1" }
                }
            })
            .to_string(),
        )
        .expect("write models");

        save_custom_provider(
            &home,
            &CustomProviderDraft {
                id: "anthropic".to_string(),
                name: None,
                base_url: "https://proxy2.example.com/v1".to_string(),
                api: "openai-completions".to_string(),
                api_key: None,
                models: vec![DeclaredModel::id_only("typo-model")],
            },
        )
        .expect("override");

        let raw: Value =
            serde_json::from_str(&fs::read_to_string(models_file(&home)).expect("read")).expect("json");
        let entry = &raw["providers"]["anthropic"];
        assert_eq!(entry["baseUrl"], "https://proxy2.example.com/v1");
        assert!(
            entry.get("models").is_none(),
            "a built-in provider's model list must not be replaced by the form's"
        );
        assert!(entry.get("api").is_none());

        let snapshot = snapshot(&home);
        let row = snapshot
            .accounts
            .iter()
            .find(|account| account.id == "anthropic")
            .expect("row");
        assert_eq!(row.source, "builtin");
        assert_eq!(
            row.base_url_override.as_deref(),
            Some("https://proxy2.example.com/v1")
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn removing_a_custom_provider_keeps_the_others_and_refuses_builtins() {
        let home = scratch("remove-custom");
        for id in ["a-one", "b-two"] {
            save_custom_provider(
                &home,
                &CustomProviderDraft {
                    id: id.to_string(),
                    name: None,
                    base_url: "https://example.com/v1".to_string(),
                    api: "openai-completions".to_string(),
                    api_key: None,
                    models: vec![DeclaredModel::id_only("m")],
                },
            )
            .expect("save");
        }
        assert!(remove_custom_provider(&home, "a-one").expect("remove"));
        let snapshot = snapshot(&home);
        assert!(snapshot.accounts.iter().all(|account| account.id != "a-one"));
        assert!(snapshot.accounts.iter().any(|account| account.id == "b-two"));
        let refused = remove_custom_provider(&home, "deepseek");
        assert!(refused.is_err(), "a built-in provider is not deletable");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn invalid_input_is_rejected_before_anything_is_written() {
        let home = scratch("invalid");
        assert!(set_key(&home, "deepseek", "   ", &[]).is_err());
        assert!(set_key(&home, "", "sk-x", &[]).is_err());
        let bad_url = save_custom_provider(
            &home,
            &CustomProviderDraft {
                id: "nope".to_string(),
                name: None,
                base_url: "ftp://example.com".to_string(),
                api: "openai-completions".to_string(),
                api_key: None,
                models: vec![DeclaredModel::id_only("m")],
            },
        );
        assert!(bad_url.is_err());
        let no_models = save_custom_provider(
            &home,
            &CustomProviderDraft {
                id: "nope".to_string(),
                name: None,
                base_url: "https://example.com/v1".to_string(),
                api: "openai-completions".to_string(),
                api_key: None,
                models: Vec::new(),
            },
        );
        assert!(no_models.is_err());
        assert!(
            !auth_file(&home).exists() && !models_file(&home).exists(),
            "a rejected write must not create a file"
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_broken_auth_file_fails_loudly_instead_of_being_replaced() {
        let home = scratch("broken");
        fs::write(auth_file(&home), "{ not json").expect("write");
        let error = set_key(&home, "deepseek", "sk-x", &[]).expect_err("must fail");
        let text = error.to_string();
        assert!(
            text.contains("auth.json") || text.contains("not a JSON object"),
            "unexpected error: {text}"
        );
        assert_eq!(fs::read_to_string(auth_file(&home)).expect("read"), "{ not json");
        let _ = fs::remove_dir_all(&home);
    }
}
