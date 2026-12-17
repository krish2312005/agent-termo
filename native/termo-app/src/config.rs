use anyhow::{anyhow, Result};
use serde_json::Value;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub protocol: String,
    pub permission_mode: String,
}

impl ProviderConfig {
    pub fn load_for(project_root: &Path, preferred_provider: Option<&str>) -> Result<Self> {
        load_env_file(&project_root.join(".env"));

        let home = env::var_os("HOME")
            .or_else(|| env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let config_dir = match env::var_os("AGENT_TERMO_DIR") {
            Some(value) => {
                let path = PathBuf::from(value);
                if path.is_absolute() {
                    path
                } else {
                    home.join(path)
                }
            }
            None => home.join(".agent-termo"),
        };
        let stored: Value = fs::read(config_dir.join("config.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null);

        let id = env_value("AGENT_TERMO_PROVIDER")
            .or_else(|| preferred_provider.map(str::to_owned))
            .or_else(|| {
                stored
                    .get("activeProvider")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "nvidia".to_owned());
        let saved = stored.get("providers").and_then(|value| value.get(&id));

        let (default_name, default_url, default_protocol, default_model) = provider_defaults(&id);
        let name = saved
            .and_then(|value| value.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(default_name)
            .to_owned();
        let base_url = env_value("AGENT_TERMO_BASE_URL")
            .or_else(|| {
                saved
                    .and_then(|value| value.get("baseUrl"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .or_else(|| {
                (id == "nvidia")
                    .then(|| stored_nim_base_url(&stored))
                    .flatten()
            })
            .or_else(|| {
                (id == "nvidia")
                    .then(|| env_value("NIM_BASE_URL"))
                    .flatten()
            })
            .unwrap_or_else(|| default_url.to_owned());
        let model = env_value("AGENT_TERMO_MODEL")
            .or_else(|| {
                saved
                    .and_then(|value| value.get("model"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .or_else(|| {
                (id == "nvidia")
                    .then(|| stored_nim_model(&stored))
                    .flatten()
            })
            .or_else(|| (id == "nvidia").then(|| env_value("NIM_MODEL")).flatten())
            .unwrap_or_else(|| {
                if id == "nvidia" {
                    "stepfun-ai/step-3.7-flash".to_owned()
                } else {
                    default_model.to_owned()
                }
            });
        let api_key = env_value("AGENT_TERMO_API_KEY")
            .or_else(|| {
                saved
                    .and_then(|value| value.get("apiKey"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .or_else(|| provider_key_env(&id).and_then(env_value))
            .or_else(|| (id == "nvidia").then(|| env_value("NIM_API_KEY")).flatten())
            .or_else(|| {
                (id == "nvidia")
                    .then(|| stored.get("nimApiKey").and_then(Value::as_str))
                    .flatten()
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        let protocol = saved
            .and_then(|value| value.get("protocol"))
            .and_then(Value::as_str)
            .unwrap_or(default_protocol)
            .to_owned();
        let permission_mode = resolve_permission_mode(
            &stored,
            env_value("AGENT_TERMO_PERMISSION_MODE"),
            env_value("AGENT_TERMO_AUTO_APPROVE"),
        );

        if base_url.trim().is_empty() {
            return Err(anyhow!(
                "No API base URL is configured for provider '{id}'. Set AGENT_TERMO_BASE_URL."
            ));
        }
        if api_key.trim().is_empty() {
            return Err(anyhow!(
                "No API key is configured for provider '{id}'. Set AGENT_TERMO_API_KEY / NIM_API_KEY or configure it in ~/.agent-termo/config.json."
            ));
        }
        if protocol != "openai" {
            return Err(anyhow!(
                "The Rust runtime currently supports OpenAI-compatible providers. Provider '{id}' uses the '{protocol}' protocol and remains available in the existing Agent-Termo CLI."
            ));
        }

        Ok(Self {
            id,
            name,
            base_url,
            api_key,
            model,
            protocol,
            permission_mode,
        })
    }
}

fn env_value(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.trim().is_empty())
}

fn stored_nim_base_url(stored: &Value) -> Option<String> {
    stored
        .get("nimBaseUrl")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn stored_nim_model(stored: &Value) -> Option<String> {
    stored
        .get("nimModel")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn resolve_permission_mode(
    stored: &Value,
    environment_mode: Option<String>,
    environment_auto_approve: Option<String>,
) -> String {
    let saved = stored
        .get("permissionMode")
        .and_then(Value::as_str)
        .filter(|mode| matches!(*mode, "ask" | "files" | "auto"))
        .or_else(|| {
            stored
                .get("autoApprove")
                .and_then(Value::as_bool)
                .filter(|enabled| *enabled)
                .map(|_| "auto")
        })
        .unwrap_or("ask");

    environment_mode
        .filter(|mode| matches!(mode.as_str(), "ask" | "files" | "auto"))
        .or_else(|| (environment_auto_approve.as_deref() == Some("1")).then(|| "auto".to_owned()))
        .unwrap_or_else(|| saved.to_owned())
}

fn provider_key_env(id: &str) -> Option<&'static str> {
    match id {
        "nvidia" => Some("NIM_API_KEY"),
        "openai" => Some("OPENAI_API_KEY"),
        "anthropic" => Some("ANTHROPIC_API_KEY"),
        "openrouter" => Some("OPENROUTER_API_KEY"),
        "google" => Some("GOOGLE_API_KEY"),
        "deepseek" => Some("DEEPSEEK_API_KEY"),
        "groq" => Some("GROQ_API_KEY"),
        "mistral" => Some("MISTRAL_API_KEY"),
        "xai" => Some("XAI_API_KEY"),
        "together" => Some("TOGETHER_API_KEY"),
        "fireworks" => Some("FIREWORKS_API_KEY"),
        "cerebras" => Some("CEREBRAS_API_KEY"),
        _ => None,
    }
}

fn provider_defaults(id: &str) -> (&'static str, &'static str, &'static str, &'static str) {
    match id {
        "nvidia" => (
            "NVIDIA NIM",
            "https://integrate.api.nvidia.com/v1",
            "openai",
            "stepfun-ai/step-3.7-flash",
        ),
        "openai" => (
            "OpenAI",
            "https://api.openai.com/v1",
            "openai",
            "gpt-6.2-astra",
        ),
        "anthropic" => (
            "Anthropic",
            "https://api.anthropic.com",
            "anthropic",
            "claude-sonnet-5-5",
        ),
        "openrouter" => (
            "OpenRouter",
            "https://openrouter.ai/api/v1",
            "openai",
            "anthropic/claude-sonnet-5-5",
        ),
        "google" => (
            "Google AI Studio",
            "https://generativelanguage.googleapis.com/v1beta/openai/",
            "openai",
            "gemini-2.5-pro",
        ),
        "deepseek" => (
            "DeepSeek",
            "https://api.deepseek.com",
            "openai",
            "deepseek-chat",
        ),
        "groq" => (
            "Groq",
            "https://api.groq.com/openai/v1",
            "openai",
            "llama-3.3-70b-versatile",
        ),
        "mistral" => (
            "Mistral AI",
            "https://api.mistral.ai/v1",
            "openai",
            "mistral-large-latest",
        ),
        "xai" => ("xAI", "https://api.x.ai/v1", "openai", "grok-3"),
        "together" => (
            "Together AI",
            "https://api.together.xyz/v1",
            "openai",
            "meta-llama/Llama-3.3-70B-Instruct-Turbo",
        ),
        "fireworks" => (
            "Fireworks AI",
            "https://api.fireworks.ai/inference/v1",
            "openai",
            "accounts/fireworks/models/llama-v3p3-70b-instruct",
        ),
        "cerebras" => (
            "Cerebras",
            "https://api.cerebras.ai/v1",
            "openai",
            "llama-3.3-70b",
        ),
        "custom" => ("Custom OpenAI-compatible API", "", "openai", ""),
        _ => ("Custom OpenAI-compatible API", "", "openai", ""),
    }
}

fn load_env_file(path: &Path) {
    let Ok(content) = fs::read_to_string(path) else {
        return;
    };
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() || env::var_os(key).is_some() {
            continue;
        }
        let value = value.trim().trim_matches(['"', '\'']);
        // This is done before the async runtime starts and only for project .env
        // compatibility with the existing CLI.
        env::set_var(key, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_defaults_keep_nvidia_as_the_default() {
        let (name, url, protocol, model) = provider_defaults("nvidia");
        assert_eq!(name, "NVIDIA NIM");
        assert_eq!(url, "https://integrate.api.nvidia.com/v1");
        assert_eq!(protocol, "openai");
        assert_eq!(model, "stepfun-ai/step-3.7-flash");
    }

    #[test]
    fn unknown_provider_does_not_fall_back_to_nvidia() {
        let (name, url, protocol, model) = provider_defaults("my-custom-provider");
        assert_eq!(name, "Custom OpenAI-compatible API");
        assert!(url.is_empty());
        assert_eq!(protocol, "openai");
        assert!(model.is_empty());
        assert_eq!(provider_key_env("my-custom-provider"), None);
    }

    #[test]
    fn provider_key_environment_names_are_stable() {
        assert_eq!(provider_key_env("openrouter"), Some("OPENROUTER_API_KEY"));
        assert_eq!(provider_key_env("nvidia"), Some("NIM_API_KEY"));
        assert_eq!(provider_key_env("custom-provider"), None);
    }

    #[test]
    fn permission_mode_defaults_to_ask_and_rejects_unknown_values() {
        let stored = serde_json::json!({"permissionMode":"unknown"});
        assert_eq!(resolve_permission_mode(&stored, None, None), "ask");
        assert_eq!(
            resolve_permission_mode(&stored, Some("unsafe".into()), None),
            "ask"
        );
        assert_eq!(
            resolve_permission_mode(&stored, None, Some("1".into())),
            "auto"
        );
    }

    #[test]
    fn permission_mode_prefers_explicit_saved_and_environment_values() {
        let stored = serde_json::json!({"permissionMode":"files", "autoApprove":true});
        assert_eq!(resolve_permission_mode(&stored, None, None), "files");
        assert_eq!(
            resolve_permission_mode(&stored, Some("ask".into()), None),
            "ask"
        );
    }

    #[test]
    fn legacy_nvidia_preferences_are_loaded() {
        let stored = serde_json::json!({
            "nimBaseUrl": "https://nim.example/v1",
            "nimModel": "nvidia/custom-model"
        });
        assert_eq!(
            stored_nim_base_url(&stored).as_deref(),
            Some("https://nim.example/v1")
        );
        assert_eq!(
            stored_nim_model(&stored).as_deref(),
            Some("nvidia/custom-model")
        );
    }
}
