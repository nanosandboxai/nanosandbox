//! Pre-flight validation for `/add <agent>`.
//!
//! Every supported agent needs credentials or provider/model configuration
//! before it can start. Without them an agent that cannot be set up inside
//! the sandbox boots and immediately exits with code 1, which the TUI
//! surfaces as `agent exited with code 1`. (Goose alone would print
//! `No provider configured. Run 'goose configure' first.`; an interactive
//! Goose panel therefore runs `goose configure` first when no provider is
//! set or saved — see `AgentCommandBuilder` — and a headless one needs
//! the keys.)
//!
//! However, most modern coding agents can be **signed in or set up inside the
//! agent**: an OAuth / device flow, or a provider-key setup in the agent's own
//! UI (oh-my-openagent). For those agents a missing environment variable is
//! *not* fatal: the agent can start and the TUI auto-opens the provider's
//! authorization URL in the host browser (see [`super::terminal`]'s auth-domain
//! whitelist). Blocking those agents would prevent that setup from ever
//! running.
//!
//! So validation has two severities:
//!
//! * [`ValidationResult::Advisory`] — the agent can sign in or set up keys
//!   inside the agent. The user gets an actionable hint but the agent is
//!   allowed to start and be set up there.
//! * [`ValidationResult::Blocking`] — the agent has no interactive sign-in
//!   path. Missing credentials would leave a dead panel whose only symptom is
//!   an opaque exit code, so the add is rejected before the sandbox starts.
//!
//! This module validates the merged panel environment **before** the sandbox
//! is created, so the user gets an actionable message instead of a dead panel
//! whose only symptom is an opaque exit code.

use std::collections::HashMap;

/// A single prerequisite an agent needs before it can start.
#[derive(Debug, Clone, Copy)]
pub struct AgentRequirement {
    /// Human-readable name shown in the error (e.g. "Anthropic API key").
    pub label: &'static str,
    /// Environment variables that satisfy this requirement. Any one is enough.
    pub keys: &'static [&'static str],
    /// Whether the requirement is mandatory. A missing mandatory requirement
    /// blocks the agent from starting.
    pub mandatory: bool,
    /// Short, copy-pasteable hint on how to satisfy the requirement.
    pub hint: &'static str,
}

/// Result of validating an agent's prerequisites.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationResult {
    /// The agent has every prerequisite it needs; it can start.
    Ok,
    /// The agent is missing prerequisites, but it can sign in or set up keys
    /// inside the agent. It can start and the user sets it up there. The
    /// message describes what is missing and how to fix it.
    Advisory(String),
    /// The agent is missing mandatory prerequisites and has no interactive
    /// sign-in path. It cannot start. The message describes what is missing
    /// and how to fix it.
    Blocking(String),
}

impl ValidationResult {
    /// `true` when the agent may start (fully configured or advisory).
    pub fn can_start(&self) -> bool {
        !matches!(self, ValidationResult::Blocking(_))
    }

    /// The user-facing message, if any.
    pub fn message(&self) -> Option<&str> {
        match self {
            ValidationResult::Ok => None,
            ValidationResult::Advisory(msg) | ValidationResult::Blocking(msg) => Some(msg),
        }
    }
}

/// Built-in agents that can sign in or set up keys inside the agent.
///
/// Most authenticate through an OAuth / device-code flow whose authorization
/// URL the TUI opens in the host browser; oh-my-openagent (OpenCode-based)
/// lets the user set a key per provider inside its own UI. Either way a
/// missing credential is advisory rather than blocking for an interactive
/// panel. Mirrors `INTERACTIVE_SIGN_IN_AGENTS` in
/// `desktop/src-tauri/src/new_agent.rs`. Gemini is not listed: Google ended
/// Gemini CLI sign-in for personal Google accounts on 2026-06-18, so it
/// needs an API key.
///
/// Keep this in sync with the auth-domain whitelist in
/// [`super::terminal`]: every agent listed here that signs in through the
/// browser must have its sign-in host whitelisted there, otherwise the
/// auto-open never fires and the advisory hint cannot be acted on.
const INTERACTIVE_SIGN_IN_AGENTS: &[&str] = &[
    "claude",
    "codex",
    "cursor",
    "goose",
    "opencode",
    "crush",
    "aider",
    "oh-my-openagent",
];

/// Returns whether the agent can sign in or set up keys inside the agent.
pub fn agent_supports_interactive_sign_in(agent: &str) -> bool {
    INTERACTIVE_SIGN_IN_AGENTS
        .iter()
        .any(|a| a.eq_ignore_ascii_case(agent))
}

/// Provider keys Goose / OpenCode / Crush accept via the OpenAI-compatible
/// provider path.
const PROVIDER_KEYS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "GOOGLE_API_KEY",
    "OPENROUTER_API_KEY",
];

/// Accepted provider credential keys for OpenCode (mirrors the configurator's
/// provider->env-key table; superset of `required_api_keys`).
const ACCEPTED_OPENCODE: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "OPENROUTER_API_KEY",
    "GOOGLE_API_KEY",
    "HF_TOKEN",
    "OPENCODE_API_KEY",
    "BAKERYHUB_API_KEY",
];

/// Accepted provider credential keys for Crush (mirrors the configurator).
const ACCEPTED_CRUSH: &[&str] = &[
    "AIHUBMIX_API_KEY",
    "VERCEL_API_KEY",
    "OPENROUTER_API_KEY",
    "GOOGLE_API_KEY",
    "VENICE_API_KEY",
    "CORTECS_API_KEY",
    "OPENCODE_API_KEY",
    "IONET_API_KEY",
    "OPENAI_API_KEY",
    "ATLASCLOUD_API_KEY",
    "FIREWORKS_API_KEY",
    "NEBIUS_API_KEY",
    "ALIBABA_SINGAPORE_API_KEY",
    "NEURALWATT_API_KEY",
    "AVIAN_API_KEY",
    "CHUTES_API_KEY",
    "BASETEN_API_KEY",
    "ANTHROPIC_API_KEY",
    "QINIUCLOUD_API_KEY",
    "AZURE_OPENAI_API_KEY",
    "SYNTHETIC_API_KEY",
    "ZAI_API_KEY",
    "ZHIPU_API_KEY",
    "GEMINI_API_KEY",
    "SCW_SECRET_KEY",
    "ALIBABA_US_API_KEY",
    "MOONSHOT_API_KEY",
    "MINIMAX_API_KEY",
    "XAI_API_KEY",
    "HF_TOKEN",
    "KIMI_CODING_API_KEY",
    "PIONEER_API_KEY",
    "CEREBRAS_API_KEY",
    "DEEPSEEK_API_KEY",
    "GROQ_API_KEY",
    "PARETO_API_KEY",
    "CORALBRICKS_API_KEY",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
];

/// Accepted provider credential keys for Aider (mirrors the configurator).
const ACCEPTED_AIDER: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
    "DEEPSEEK_API_KEY",
    "OPENROUTER_API_KEY",
    "GROQ_API_KEY",
    "FIREWORKS_API_KEY",
    "AZURE_API_KEY",
    "XAI_API_KEY",
    "COHERE_API_KEY",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
];

/// Accepted provider credential keys for Oh-My-OpenAgent (mirrors the
/// configurator's provider->env-key table; superset of `required_api_keys`).
const ACCEPTED_OMO: &[&str] = &[
    "ALIBABA_TOKEN_PLAN_API_KEY",
    "ANTHROPIC_API_KEY",
    "ANT_LING_API_KEY",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AZURE_OPENAI_API_KEY",
    "BASETEN_API_KEY",
    "CEREBRAS_API_KEY",
    "CLOUDFLARE_ACCOUNT_ID",
    "CLOUDFLARE_API_KEY",
    "CLOUDFLARE_API_TOKEN",
    "CLOUDFLARE_GATEWAY_ID",
    "DEEPSEEK_API_KEY",
    "DEVIN_API_KEY",
    "FIREWORKS_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GROQ_API_KEY",
    "HF_TOKEN",
    "KIMI_CODING_API_KEY",
    "MINIMAX_API_KEY",
    "MISTRAL_API_KEY",
    "MOONSHOT_API_KEY",
    "NVIDIA_API_KEY",
    "OPENAI_API_KEY",
    "OPENCODE_API_KEY",
    "OPENROUTER_API_KEY",
    "OPEN_GATEWAY_API_KEY",
    "QWEN_TOKEN_PLAN_API_KEY",
    "RADIUS_API_KEY",
    "TOGETHER_API_KEY",
    "VENICE_API_KEY",
    "VERCEL_API_KEY",
    "XAI_API_KEY",
    "XIAOMI_API_KEY",
    "ZAI_API_KEY",
];

/// Returns the requirements for an agent.
///
/// Agents not listed here (custom images, unknown names) have no mandatory
/// requirements, so validation is a no-op for them.
pub fn agent_requirements(agent: &str) -> &'static [AgentRequirement] {
    match agent {
        "claude" => &[AgentRequirement {
            label: "Anthropic API key",
            keys: &["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"],
            mandatory: true,
            hint: "export ANTHROPIC_API_KEY=sk-ant-... (or CLAUDE_CODE_OAUTH_TOKEN=...) before launching the TUI, or sign in through the browser",
        }],
        "codex" => &[AgentRequirement {
            label: "OpenAI API key",
            keys: &["OPENAI_API_KEY", "CODEX_API_KEY"],
            mandatory: true,
            hint: "export OPENAI_API_KEY=sk-... (or CODEX_API_KEY=...) before launching the TUI, or sign in through the browser",
        }],
        "goose" => &[
            AgentRequirement {
                label: "Goose provider",
                keys: &["GOOSE_PROVIDER"],
                mandatory: true,
                hint: "export GOOSE_PROVIDER=anthropic (or openai, google, openrouter), or set it up in 'goose configure' (an interactive panel opens it when no provider is set)",
            },
            AgentRequirement {
                label: "Goose model",
                keys: &["GOOSE_MODEL"],
                mandatory: true,
                hint: "export GOOSE_MODEL=claude-sonnet-4-5-20250929 (or another model id), or run 'goose configure'",
            },
            AgentRequirement {
                label: "Provider API key",
                keys: PROVIDER_KEYS,
                mandatory: true,
                hint: "export ANTHROPIC_API_KEY=... or OPENAI_API_KEY=... matching GOOSE_PROVIDER, or sign in through the browser",
            },
        ],
        "gemini" => &[AgentRequirement {
            label: "Gemini API key",
            keys: &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
            mandatory: true,
            hint: "export GEMINI_API_KEY=... (Gemini API, from Google AI Studio) or GOOGLE_API_KEY=... with GOOGLE_CLOUD_PROJECT or GOOGLE_GENAI_USE_VERTEXAI=true (Vertex AI) before launching the TUI. Google sign-in in Gemini CLI no longer works for personal Google accounts (Google ended it on 2026-06-18)",
        }],
        "cursor" => &[AgentRequirement {
            label: "Cursor API key",
            keys: &["CURSOR_API_KEY"],
            mandatory: true,
            hint: "export CURSOR_API_KEY=... before launching the TUI, or sign in through the browser",
        }],
        "opencode" => &[AgentRequirement {
            label: "Provider API key",
            keys: ACCEPTED_OPENCODE,
            mandatory: true,
            hint: "export ANTHROPIC_API_KEY=... or OPENAI_API_KEY=... before launching the TUI, or sign in through the browser",
        }],
        "aider" => &[AgentRequirement {
            label: "Provider API key",
            keys: ACCEPTED_AIDER,
            mandatory: true,
            hint: "export ANTHROPIC_API_KEY=... or OPENAI_API_KEY=... before launching the TUI, or sign in through the browser",
        }],
        "crush" => &[AgentRequirement {
            label: "Provider API key",
            keys: ACCEPTED_CRUSH,
            mandatory: true,
            hint: "export ANTHROPIC_API_KEY=... or OPENAI_API_KEY=... before launching the TUI, or sign in through the browser",
        }],
        "oh-my-openagent" => &[AgentRequirement {
            label: "OmO provider API key",
            keys: ACCEPTED_OMO,
            mandatory: true,
            hint: "export one of the provider keys (e.g. OPENAI_API_KEY=sk-..., ANTHROPIC_API_KEY=sk-ant-..., or OPENROUTER_API_KEY=sk-or-...) before launching the TUI, or set up a provider key inside OmO.",
        }],
        "oh-my-codex" => &[AgentRequirement {
            label: "OpenAI API key (OMX)",
            keys: &["OPENAI_API_KEY", "CODEX_API_KEY"],
            mandatory: true,
            hint: "export OPENAI_API_KEY=sk-... (or CODEX_API_KEY=...) before launching the TUI. OMX has no browser sign-in flow in this sandbox.",
        }],
        "oh-my-claude" => &[AgentRequirement {
            label: "Anthropic API key (OMC)",
            keys: &["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"],
            mandatory: true,
            hint: "export ANTHROPIC_API_KEY=sk-ant-... (or CLAUDE_CODE_OAUTH_TOKEN=...) before launching the TUI. OMC has no browser sign-in flow in this sandbox.",
        }],
        _ => &[],
    }
}

/// Validate an agent's merged environment against its requirements.
///
/// Returns [`ValidationResult::Ok`] when the agent can start, an
/// [`ValidationResult::Advisory`] when credentials are missing but the agent
/// can sign in or set up keys inside the agent (the agent may still start),
/// or a [`ValidationResult::Blocking`] when credentials are missing and the
/// agent cannot be set up interactively.
pub fn validate_agent(agent: &str, env: &HashMap<String, String>) -> ValidationResult {
    let reqs = agent_requirements(agent);
    let missing: Vec<&AgentRequirement> = reqs
        .iter()
        .filter(|r| r.mandatory && !r.keys.iter().any(|k| env.contains_key(*k)))
        .collect();
    if missing.is_empty() {
        return ValidationResult::Ok;
    }

    let msg = build_message(agent, &missing);
    if agent_supports_interactive_sign_in(agent) {
        ValidationResult::Advisory(msg)
    } else {
        ValidationResult::Blocking(msg)
    }
}

/// Build the multi-line, user-facing message for missing requirements.
fn build_message(agent: &str, missing: &[&AgentRequirement]) -> String {
    let mut lines = vec![format!("Agent '{}' is missing credentials:", agent)];
    for r in missing {
        lines.push(format!(
            "  - {} (set one of: {})",
            r.label,
            r.keys.join(", ")
        ));
    }
    lines.push(String::new());
    lines.push("How to fix:".to_string());
    for r in missing {
        lines.push(format!("  - {}", r.hint));
    }
    lines.push(String::new());
    lines.push("Or add the keys to a per-panel env file: /add <agent> --env-file .env".to_string());
    lines.push("Or set them in the TUI at runtime: /env ANTHROPIC_API_KEY=sk-ant-...".to_string());
    if agent_supports_interactive_sign_in(agent) {
        lines.push(
            "Or sign in or set up keys inside the agent — the TUI opens sign-in URLs automatically."
                .to_string(),
        );
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn advisory_message(result: ValidationResult) -> String {
        match result {
            ValidationResult::Advisory(msg) => msg,
            other => panic!("expected Advisory, got {other:?}"),
        }
    }

    #[test]
    fn unknown_agent_has_no_requirements() {
        assert!(agent_requirements("myagent").is_empty());
        assert_eq!(validate_agent("myagent", &env(&[])), ValidationResult::Ok);
    }

    #[test]
    fn interactive_sign_in_agents() {
        for agent in [
            "claude",
            "codex",
            "cursor",
            "goose",
            "opencode",
            "crush",
            "aider",
            "oh-my-openagent",
        ] {
            assert!(
                agent_supports_interactive_sign_in(agent),
                "{agent} should sign in or set up keys inside the agent"
            );
        }
        assert!(!agent_supports_interactive_sign_in("myagent"));
        assert!(
            !agent_supports_interactive_sign_in("gemini"),
            "Gemini CLI sign-in ended for personal Google accounts"
        );
    }

    #[test]
    fn claude_is_advisory_when_key_missing() {
        let msg = advisory_message(validate_agent("claude", &env(&[])));
        assert!(msg.contains("Anthropic API key"), "got: {msg}");
        assert!(msg.contains("ANTHROPIC_API_KEY"), "got: {msg}");
        assert!(msg.contains("browser"), "got: {msg}");

        // Either an API key or an OAuth token satisfies the requirement.
        assert_eq!(
            validate_agent("claude", &env(&[("ANTHROPIC_API_KEY", "sk")])),
            ValidationResult::Ok
        );
        assert_eq!(
            validate_agent("claude", &env(&[("CLAUDE_CODE_OAUTH_TOKEN", "t")])),
            ValidationResult::Ok
        );
    }

    #[test]
    fn codex_is_advisory_when_key_missing() {
        let msg = advisory_message(validate_agent("codex", &env(&[])));
        assert!(msg.contains("OpenAI API key"), "got: {msg}");
        assert_eq!(
            validate_agent("codex", &env(&[("OPENAI_API_KEY", "sk")])),
            ValidationResult::Ok
        );
        assert_eq!(
            validate_agent("codex", &env(&[("CODEX_API_KEY", "sk")])),
            ValidationResult::Ok
        );
    }

    #[test]
    fn goose_is_advisory_when_provider_model_and_key_missing() {
        // Nothing set: provider, model, and key are all reported.
        let msg = advisory_message(validate_agent("goose", &env(&[])));
        assert!(msg.contains("Goose provider"), "got: {msg}");
        assert!(msg.contains("Goose model"), "got: {msg}");
        assert!(msg.contains("Provider API key"), "got: {msg}");
        assert!(msg.contains("browser"), "got: {msg}");

        // Provider + model but no key: only the key is reported.
        let msg = advisory_message(validate_agent(
            "goose",
            &env(&[("GOOSE_PROVIDER", "anthropic"), ("GOOSE_MODEL", "m")]),
        ));
        assert!(!msg.contains("Goose provider"), "got: {msg}");
        assert!(!msg.contains("Goose model"), "got: {msg}");
        assert!(msg.contains("Provider API key"), "got: {msg}");

        // Everything set: passes.
        assert_eq!(
            validate_agent(
                "goose",
                &env(&[
                    ("GOOSE_PROVIDER", "anthropic"),
                    ("GOOSE_MODEL", "m"),
                    ("ANTHROPIC_API_KEY", "sk"),
                ]),
            ),
            ValidationResult::Ok
        );
    }

    #[test]
    fn gemini_is_blocking_when_key_missing() {
        let msg = match validate_agent("gemini", &env(&[])) {
            ValidationResult::Blocking(msg) => msg,
            other => panic!("expected Blocking, got {other:?}"),
        };
        assert!(msg.contains("Gemini API key"), "got: {msg}");
        assert!(
            msg.contains("no longer works for personal Google accounts"),
            "got: {msg}"
        );
        assert!(!msg.contains("set up keys inside the agent"), "got: {msg}");
        assert_eq!(
            validate_agent("gemini", &env(&[("GEMINI_API_KEY", "k")])),
            ValidationResult::Ok
        );
        assert_eq!(
            validate_agent("gemini", &env(&[("GOOGLE_API_KEY", "k")])),
            ValidationResult::Ok
        );
    }

    #[test]
    fn provider_agents_are_advisory_when_key_missing() {
        for agent in ["opencode", "crush", "aider"] {
            let msg = advisory_message(validate_agent(agent, &env(&[])));
            assert!(msg.contains("Provider API key"), "{agent} got: {msg}");
            assert!(msg.contains("browser"), "{agent} got: {msg}");
            // Each agent's own key set should satisfy it.
            for req in agent_requirements(agent) {
                for key in req.keys {
                    assert_eq!(
                        validate_agent(agent, &env(&[(key, "x")])),
                        ValidationResult::Ok,
                        "{agent} should accept {key}"
                    );
                }
            }
        }
    }

    #[test]
    fn advisory_message_lists_every_missing_requirement_and_hints() {
        let msg = advisory_message(validate_agent("goose", &env(&[])));
        assert!(msg.contains("How to fix:"), "got: {msg}");
        assert!(msg.contains("--env-file"), "got: {msg}");
        assert!(msg.contains("/env ANTHROPIC_API_KEY"), "got: {msg}");
    }

    #[test]
    fn all_requirement_bearing_builtins_are_advisory() {
        // Every listed agent that has requirements must be advisory (never
        // blocking), because each can sign in or set up keys inside the agent.
        for agent in INTERACTIVE_SIGN_IN_AGENTS {
            if agent_requirements(agent).is_empty() {
                continue;
            }
            let result = validate_agent(agent, &env(&[]));
            assert!(
                matches!(result, ValidationResult::Advisory(_)),
                "{agent} should be Advisory, got {result:?}"
            );
        }
    }

    #[test]
    fn oh_my_codex_and_claude_are_blocking_when_key_missing() {
        for agent in ["oh-my-codex", "oh-my-claude"] {
            let reqs = agent_requirements(agent);
            assert!(
                reqs.iter().any(|r| r.mandatory),
                "{agent} should have a mandatory requirement"
            );
            let result = validate_agent(agent, &env(&[]));
            assert!(
                matches!(result, ValidationResult::Blocking(_)),
                "{agent} should be Blocking, got {result:?}"
            );
            assert!(
                !agent_supports_interactive_sign_in(agent),
                "{agent} must not sign in or set up keys inside the agent"
            );
        }
    }

    #[test]
    fn oh_my_openagent_is_advisory_when_key_missing() {
        // OmO is OpenCode-based: the user can set a key per provider inside
        // its UI, so an interactive panel may start without one.
        let msg = advisory_message(validate_agent("oh-my-openagent", &env(&[])));
        assert!(msg.contains("OmO provider API key"), "got: {msg}");
        assert!(msg.contains("inside OmO"), "got: {msg}");
        assert!(msg.contains("set up keys inside the agent"), "got: {msg}");
    }

    #[test]
    fn oh_my_openagent_accepts_openrouter_key() {
        assert_eq!(
            validate_agent(
                "oh-my-openagent",
                &env(&[("OPENROUTER_API_KEY", "sk-or-test")])
            ),
            ValidationResult::Ok,
            "OmO must accept an OpenRouter key (native model_profiles can target OpenRouter)"
        );
        // Scope guard: the other oh-my-* agents must still require their own provider key.
        for agent in ["oh-my-codex", "oh-my-claude"] {
            assert!(
                matches!(
                    validate_agent(agent, &env(&[("OPENROUTER_API_KEY", "sk-or-test")])),
                    ValidationResult::Blocking(_)
                ),
                "{agent} must not be unblocked by an OpenRouter key"
            );
        }
    }

    #[test]
    fn can_start_contract() {
        assert!(ValidationResult::Ok.can_start());
        assert!(ValidationResult::Advisory("warn".into()).can_start());
        assert!(!ValidationResult::Blocking("err".into()).can_start());
        assert_eq!(ValidationResult::Ok.message(), None);
        assert_eq!(
            ValidationResult::Advisory("warn".into()).message(),
            Some("warn")
        );
    }

    // Local copies of the configurator's provider->env-key tables. These are
    // intentionally duplicated here (not referencing the production consts) so
    // the tests fail before the accepted sets are widened and pass after.
    const OPENCODE_KEYS: &[&str] = &[
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "OPENROUTER_API_KEY",
        "HF_TOKEN",
        "OPENCODE_API_KEY",
        "BAKERYHUB_API_KEY",
    ];
    const CRUSH_KEYS: &[&str] = &[
        "AIHUBMIX_API_KEY",
        "VERCEL_API_KEY",
        "OPENROUTER_API_KEY",
        "VENICE_API_KEY",
        "CORTECS_API_KEY",
        "OPENCODE_API_KEY",
        "IONET_API_KEY",
        "OPENAI_API_KEY",
        "ATLASCLOUD_API_KEY",
        "FIREWORKS_API_KEY",
        "NEBIUS_API_KEY",
        "ALIBABA_SINGAPORE_API_KEY",
        "NEURALWATT_API_KEY",
        "AVIAN_API_KEY",
        "CHUTES_API_KEY",
        "BASETEN_API_KEY",
        "ANTHROPIC_API_KEY",
        "QINIUCLOUD_API_KEY",
        "AZURE_OPENAI_API_KEY",
        "SYNTHETIC_API_KEY",
        "ZAI_API_KEY",
        "ZHIPU_API_KEY",
        "GEMINI_API_KEY",
        "SCW_SECRET_KEY",
        "ALIBABA_US_API_KEY",
        "MOONSHOT_API_KEY",
        "MINIMAX_API_KEY",
        "XAI_API_KEY",
        "HF_TOKEN",
        "KIMI_CODING_API_KEY",
        "PIONEER_API_KEY",
        "CEREBRAS_API_KEY",
        "DEEPSEEK_API_KEY",
        "GROQ_API_KEY",
        "PARETO_API_KEY",
        "CORALBRICKS_API_KEY",
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "GOOGLE_APPLICATION_CREDENTIALS",
    ];
    const AIDER_KEYS: &[&str] = &[
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "GEMINI_API_KEY",
        "DEEPSEEK_API_KEY",
        "OPENROUTER_API_KEY",
        "GROQ_API_KEY",
        "FIREWORKS_API_KEY",
        "AZURE_API_KEY",
        "XAI_API_KEY",
        "COHERE_API_KEY",
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "GOOGLE_APPLICATION_CREDENTIALS",
    ];

    #[test]
    fn opencode_accepts_every_extended_key() {
        for key in OPENCODE_KEYS {
            assert_eq!(
                validate_agent("opencode", &env(&[(key, "x")])),
                ValidationResult::Ok,
                "opencode should accept {key}"
            );
        }
    }

    #[test]
    fn crush_accepts_every_extended_key() {
        for key in CRUSH_KEYS {
            assert_eq!(
                validate_agent("crush", &env(&[(key, "x")])),
                ValidationResult::Ok,
                "crush should accept {key}"
            );
        }
    }

    #[test]
    fn aider_accepts_every_extended_key() {
        for key in AIDER_KEYS {
            assert_eq!(
                validate_agent("aider", &env(&[(key, "x")])),
                ValidationResult::Ok,
                "aider should accept {key}"
            );
        }
    }

    #[test]
    fn accepted_sets_are_supersets_of_autodetect() {
        for agent in ["opencode", "crush", "aider", "goose"] {
            let accepted: Vec<&str> = agent_requirements(agent)
                .iter()
                .flat_map(|r| r.keys.iter().copied())
                .collect();
            for (key, _is_required) in crate::tui::run::required_api_keys(agent) {
                assert!(
                    accepted.contains(&key),
                    "{agent} auto-detects {key} but does not accept it"
                );
            }
        }
    }

    #[test]
    fn catalog_providers_match_agent_requirements() {
        for agent in [
            "claude", "codex", "goose", "cursor", "opencode", "aider", "gemini", "crush",
        ] {
            let accepted: std::collections::BTreeSet<String> =
                sandbox::providers::accepted_keys(agent)
                    .into_iter()
                    .collect();
            let required: std::collections::BTreeSet<String> = agent_requirements(agent)
                .iter()
                .flat_map(|r| r.keys.iter().map(|k| (*k).to_string()))
                .collect();
            let extra: Vec<&String> = required.difference(&accepted).collect();
            assert!(
                extra
                    .iter()
                    .all(|k| k.as_str() == "GOOSE_PROVIDER" || k.as_str() == "GOOSE_MODEL"),
                "{agent}: requirement keys absent from the catalog: {extra:?}"
            );
            let missing: Vec<&String> = accepted.difference(&required).collect();
            assert!(
                missing.is_empty(),
                "{agent}: catalog keys the TUI does not accept: {missing:?}"
            );
        }
    }
}
