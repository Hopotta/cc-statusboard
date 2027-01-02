use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedModelIdentity {
    pub raw_model_id: String,
    pub base_model: String,
    pub family_fallback: Option<String>,
    pub thinking_effort: Option<String>,
}

fn vendor_prefix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:anthropic|openai|google|deepseek|minimax|openrouter|zhipu|z-ai|moonshotai|x-ai|qwen|meta-llama)/")
            .expect("valid vendor prefix regex")
    })
}

fn effort_suffix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:[-_:])(xhigh|ultra|max|high|medium|med|low|minimal|none|thinking)$")
            .expect("valid thinking effort regex")
    })
}

fn release_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:-(?:preview|exp|experimental|latest|thinking)|(?:[-@][0-9]{8}|-[0-9]{4}-[0-9]{2}-[0-9]{2})(?:-v[0-9]+)?|-v[0-9]+)$")
            .expect("valid release tag regex")
    })
}

/// Normalize a raw provider model identifier:
/// 1. Strip vendor prefix (`anthropic/`, `google/`, `openai/`, etc.).
/// 2. Detect & strip trailing `thinking_effort` tokens (`xhigh`, `high`, `medium`, `low`, `max`, `ultra`, ...).
/// 3. Produce an optional `family_fallback` without trailing date/preview tags (`-20250929`, `-preview`).
pub fn parse_model_identity(raw_model_id: &str) -> ParsedModelIdentity {
    let trimmed = raw_model_id.trim();
    let without_vendor = vendor_prefix_re().replace(trimmed, "").into_owned();

    let (base_model, thinking_effort) =
        if let Some(caps) = effort_suffix_re().captures(&without_vendor) {
            let full = caps.get(0).expect("match 0");
            let candidate = without_vendor[..full.start()].trim();
            if !candidate.is_empty() {
                let effort = caps
                    .get(1)
                    .map(|m| m.as_str().to_ascii_lowercase())
                    .unwrap_or_default();
                (candidate.to_string(), Some(effort))
            } else {
                (without_vendor, None)
            }
        } else {
            (without_vendor, None)
        };

    let stripped = release_tag_re().replace(&base_model, "").trim().to_string();
    let family_fallback = if !stripped.is_empty() && stripped != base_model {
        Some(stripped)
    } else {
        None
    };

    ParsedModelIdentity {
        raw_model_id: trimmed.to_string(),
        base_model,
        family_fallback,
        thinking_effort,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_thinking_effort_and_vendor() {
        let id = parse_model_identity("google/gemini-4-neon-xhigh");
        assert_eq!(id.base_model, "gemini-4-neon");
        assert_eq!(id.thinking_effort.as_deref(), Some("xhigh"));
        assert_eq!(id.family_fallback, None);
    }

    #[test]
    fn strips_date_and_preview_for_fallback() {
        let id = parse_model_identity("claude-sonnet-4-5-20250929");
        assert_eq!(id.base_model, "claude-sonnet-4-5-20250929");
        assert_eq!(id.family_fallback.as_deref(), Some("claude-sonnet-4-5"));
        assert_eq!(id.thinking_effort, None);

        let id2 = parse_model_identity("gemini-3-pro-preview-high");
        assert_eq!(id2.base_model, "gemini-3-pro-preview");
        assert_eq!(id2.family_fallback.as_deref(), Some("gemini-3-pro"));
        assert_eq!(id2.thinking_effort.as_deref(), Some("high"));

        // Provider model identity regression cases
        let golden = [
            (
                "openrouter/gpt-6-sol-2026-09-01-high",
                "gpt-6-sol-2026-09-01",
                Some("high"),
                Some("gpt-6-sol"),
            ),
            ("z-ai/glm-5-thinking", "glm-5", Some("thinking"), None),
            ("x-ai/grok-4.7:ultra", "grok-4.7", Some("ultra"), None),
            (
                "qwen/qwen3-coder-local_med",
                "qwen3-coder-local",
                Some("med"),
                None,
            ),
            (
                "moonshotai/kimi-k2-preview-minimal",
                "kimi-k2-preview",
                Some("minimal"),
                Some("kimi-k2"),
            ),
            (
                "meta-llama/llama-4-maverick@20260401",
                "llama-4-maverick@20260401",
                None,
                Some("llama-4-maverick"),
            ),
        ];
        for (raw, base, effort, fb) in golden {
            let parsed = parse_model_identity(raw);
            assert_eq!(parsed.base_model, base, "base mismatch for {raw}");
            assert_eq!(
                parsed.thinking_effort.as_deref(),
                effort,
                "effort mismatch for {raw}"
            );
            assert_eq!(
                parsed.family_fallback.as_deref(),
                fb,
                "fallback mismatch for {raw}"
            );
        }
    }
}
