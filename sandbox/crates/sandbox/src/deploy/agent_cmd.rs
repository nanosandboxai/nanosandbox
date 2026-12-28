//! Agent command builder — ported from the legacy in-VM Go gateway (`buildAgentCommand`).
//!
//! Builds the CLI invocation (binary + args) for each agent type, and resolves
//! the environment map passed to the VM boot.

use super::GUEST_HOME;
use crate::config::{AgentType, Permissions};
use std::collections::HashMap;

/// A resolved agent command: binary path + arguments.
#[derive(Debug, Clone)]
pub struct AgentCommand {
    /// The binary to execute (e.g. "claude", "goose", "codex", "cursor-agent").
    pub binary: String,
    /// Arguments to pass to the binary.
    pub args: Vec<String>,
}

/// Agent command builder.
pub struct AgentCommandBuilder;

/// The `sh -c` script interactive goose runs through (`"$@"` is
/// `goose session`): `goose configure` first when no provider is set in
/// the environment or saved in the sandbox's goose config (under `$HOME`,
/// so a root or custom-home sandbox reads its own).
const GOOSE_INTERACTIVE_SCRIPT: &str = "if [ -z \"$GOOSE_PROVIDER\" ] && ! grep -qs '^GOOSE_PROVIDER:' \"$HOME/.config/goose/config.yaml\"; then goose configure; fi; exec \"$@\"";

/// The `sh -c` script interactive codex runs through: `"$@"` is `codex` and
/// its args; `--no-daemon` is appended when the guest has no `ps`.
const CODEX_NO_PS_WRAPPER: &str =
    "command -v ps >/dev/null 2>&1 || set -- \"$@\" --no-daemon; exec \"$@\"";

impl AgentCommandBuilder {
    /// Build the agent CLI command from configuration.
    ///
    /// * `agent_type` - The agent type.
    /// * `prompt` - The initial task prompt (for headless mode) or empty for interactive.
    /// * `auto_mode` - Whether to run in fully autonomous mode.
    /// * `interactive` - Run the agent's interactive UI (omit headless flags).
    /// * `permissions` - The permission level.
    /// * `model` - Optional model override.
    pub fn build(
        agent_type: &AgentType,
        prompt: &str,
        auto_mode: bool,
        interactive: bool,
        permissions: Permissions,
        model: Option<&str>,
    ) -> AgentCommand {
        Self::build_with_session(
            agent_type,
            prompt,
            auto_mode,
            interactive,
            permissions,
            model,
            None,
        )
    }

    /// Build the agent CLI command from configuration, optionally resuming an
    /// agent-native session.
    ///
    /// * `resume_session_id` - When `Some(id)`, the agent is launched with its
    ///   native resume flag (currently only codex honors this; other agents
    ///   ignore it and behave as if `None`).
    pub fn build_with_session(
        agent_type: &AgentType,
        prompt: &str,
        auto_mode: bool,
        interactive: bool,
        permissions: Permissions,
        model: Option<&str>,
        resume_session_id: Option<&str>,
    ) -> AgentCommand {
        let effective_permissions = permissions.effective(auto_mode);

        let interactive = interactive && !auto_mode;

        match agent_type {
            AgentType::Claude => {
                Self::build_claude(prompt, interactive, effective_permissions, model)
            }
            AgentType::Codex => Self::build_codex(
                prompt,
                interactive,
                effective_permissions,
                model,
                resume_session_id,
            ),
            AgentType::Goose => {
                Self::build_goose(prompt, interactive, effective_permissions, model)
            }
            AgentType::Cursor => {
                Self::build_cursor(prompt, auto_mode, interactive, effective_permissions, model)
            }
            AgentType::Opencode => {
                Self::build_opencode(prompt, interactive, effective_permissions, model)
            }
            AgentType::Aider => {
                Self::build_aider(prompt, interactive, effective_permissions, model)
            }
            AgentType::Gemini => {
                Self::build_gemini(prompt, interactive, effective_permissions, model)
            }
            AgentType::Crush => {
                Self::build_crush(prompt, interactive, effective_permissions, model)
            }
            AgentType::OhMyOpenAgent => {
                Self::build_oh_my_openagent(prompt, interactive, effective_permissions, model)
            }
            AgentType::OhMyCodex => {
                Self::build_oh_my_codex(prompt, interactive, effective_permissions, model)
            }
            AgentType::OhMyClaude => {
                Self::build_oh_my_claude(prompt, effective_permissions, interactive, model)
            }
        }
    }

    /// Build the environment map for the VM boot.
    ///
    /// This includes:
    /// - Base env vars from the sandbox config
    /// - Agent-specific env vars (e.g. GOOSE_MODE for permissions)
    /// - Secrets are NOT included here — they are passed via `krun_set_env`
    ///   at boot time by the supervisor and never written to disk.
    ///
    /// Returns the env map to pass to the VM boot config.
    pub fn build_env(
        agent_type: &AgentType,
        auto_mode: bool,
        permissions: Permissions,
        base_env: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        let mut env = base_env.clone();
        // The guest rootfs is read-only, so `/tmp` is not writable by the
        // non-root agent user; tools that create temp files (e.g. goose's
        // extension loader) fail with `Permission denied` on `/tmp/.tmpXXXX`.
        // Point TMPDIR at the writable per-sandbox metadata dir; an explicit
        // sandbox.yml TMPDIR wins.
        env.entry("TMPDIR".to_string())
            .or_insert_with(|| format!("{}/.nanosandbox", GUEST_HOME));
        let effective_permissions = permissions.effective(auto_mode);

        // Agent-specific env vars
        match agent_type {
            AgentType::Goose => match effective_permissions {
                Permissions::AllowAll => {
                    env.insert("GOOSE_MODE".to_string(), "auto".to_string());
                }
                Permissions::AcceptEdits => {
                    env.insert("GOOSE_MODE".to_string(), "smart_approve".to_string());
                }
                Permissions::Default => {}
            },
            AgentType::Cursor => {
                // Cursor's debug log lives at /tmp/cursor-agent-logs-<uid>/ with
                // an absolute `latest.log` symlink the macOS virtiofs passthrough
                // cannot resolve (ELOOP), which crashes the agent right after
                // sign-in. Disable the debug log so it never touches that path.
                env.insert(
                    "CURSOR_AGENT_DISABLE_DEBUG_LOG".to_string(),
                    "1".to_string(),
                );
            }
            AgentType::Claude => {
                // Relocate Claude's config dir to the mounted ~/.claude so the
                // pre-seeded `.claude.json` trust file (see `config_gen`) is found
                // and the workspace-trust dialog is auto-accepted.
                env.insert(
                    "CLAUDE_CONFIG_DIR".to_string(),
                    "/home/developer/.claude".to_string(),
                );
            }
            _ => {}
        }

        env
    }

    // ── Claude Code ─────────────────────────────────────────────────

    fn build_claude(
        prompt: &str,
        interactive: bool,
        permissions: Permissions,
        model: Option<&str>,
    ) -> AgentCommand {
        let mut args = Vec::new();

        if !interactive && !prompt.is_empty() {
            args.push("--print".to_string());
            args.push(prompt.to_string());
            args.push("--verbose".to_string());
            args.push("--output-format".to_string());
            args.push("stream-json".to_string());
            args.push("--include-partial-messages".to_string());
        }

        match permissions {
            Permissions::AllowAll => {
                args.push("--dangerously-skip-permissions".to_string());
            }
            Permissions::AcceptEdits => {
                args.push("--permission-mode".to_string());
                args.push("acceptEdits".to_string());
            }
            Permissions::Default => {}
        }

        if let Some(m) = model {
            args.push("--model".to_string());
            args.push(m.to_string());
        }

        AgentCommand {
            binary: "claude".to_string(),
            args,
        }
    }

    // ── Codex ───────────────────────────────────────────────────────

    fn build_codex(
        prompt: &str,
        interactive: bool,
        permissions: Permissions,
        model: Option<&str>,
        resume_session_id: Option<&str>,
    ) -> AgentCommand {
        let mut args = Vec::new();

        if let Some(id) = resume_session_id {
            if interactive {
                args.push("resume".to_string());
                args.push(id.to_string());
            } else {
                args.push("exec".to_string());
                args.push("--skip-git-repo-check".to_string());

                match permissions {
                    Permissions::AllowAll | Permissions::AcceptEdits => {
                        args.push("--dangerously-bypass-approvals-and-sandbox".to_string());
                    }
                    Permissions::Default => {}
                }

                args.push("--json".to_string());

                if let Some(m) = model {
                    args.push("--model".to_string());
                    args.push(m.to_string());
                }

                args.push("resume".to_string());
                args.push(id.to_string());

                if !prompt.is_empty() {
                    args.push(prompt.to_string());
                }
            }
        } else if !interactive {
            args.push("exec".to_string());
            args.push("--skip-git-repo-check".to_string());

            match permissions {
                Permissions::AllowAll | Permissions::AcceptEdits => {
                    args.push("--dangerously-bypass-approvals-and-sandbox".to_string());
                }
                Permissions::Default => {}
            }

            args.push("--json".to_string());

            if let Some(m) = model {
                args.push("--model".to_string());
                args.push(m.to_string());
            }

            if !prompt.is_empty() {
                args.push(prompt.to_string());
            }
        }

        if interactive {
            match permissions {
                Permissions::AllowAll => {
                    args.push("--dangerously-bypass-approvals-and-sandbox".to_string());
                }
                Permissions::AcceptEdits => {
                    args.push("-a".to_string());
                    args.push("on-request".to_string());
                    args.push("-s".to_string());
                    args.push("workspace-write".to_string());
                }
                Permissions::Default => {}
            }
            // Interactive codex (0.171+) starts a pid-managed background app
            // server and checks it with `ps`; an image without procps fails
            // with "failed to invoke ps ... rerun with --no-daemon". Without
            // `ps`, run it without that server: `--no-daemon` is a flag of the
            // interactive CLI and of `codex resume`, so it goes last.
            let mut wrapped = vec![
                "-c".to_string(),
                CODEX_NO_PS_WRAPPER.to_string(),
                "sh".to_string(),
                "codex".to_string(),
            ];
            wrapped.extend(args);
            return AgentCommand {
                binary: "sh".to_string(),
                args: wrapped,
            };
        }

        // `codex exec` reads additional input from stdin; the runtime hands the
        // agent a pipe, so without this it blocks. Redirect stdin to `/dev/null`
        // via a shell wrapper; `"$@"` forwards the args verbatim.
        let mut wrapped = vec![
            "-c".to_string(),
            "exec \"$@\" < /dev/null".to_string(),
            "sh".to_string(),
            "codex".to_string(),
        ];
        wrapped.extend(args);
        AgentCommand {
            binary: "sh".to_string(),
            args: wrapped,
        }
    }

    // ── Goose ───────────────────────────────────────────────────────

    fn build_goose(
        prompt: &str,
        interactive: bool,
        _permissions: Permissions,
        _model: Option<&str>,
    ) -> AgentCommand {
        let mut args = Vec::new();

        if interactive {
            // With no provider configured `goose session` exits 1 ("No
            // provider configured. Run 'goose configure' first."). Run
            // `goose configure` first in that case: no `GOOSE_PROVIDER` in
            // the environment and none saved in the sandbox's goose config
            // (~/.config/goose persists per sandbox). Then the session.
            return AgentCommand {
                binary: "sh".to_string(),
                args: vec![
                    "-c".to_string(),
                    GOOSE_INTERACTIVE_SCRIPT.to_string(),
                    "sh".to_string(),
                    "goose".to_string(),
                    "session".to_string(),
                ],
            };
        } else if !prompt.is_empty() {
            args.push("run".to_string());
            args.push("--text".to_string());
            args.push(prompt.to_string());
        }
        // Headless with empty prompt: bare `goose` (never `goose configure`).

        AgentCommand {
            binary: "goose".to_string(),
            args,
        }
    }

    // ── Cursor Agent ────────────────────────────────────────────────

    fn build_cursor(
        prompt: &str,
        auto_mode: bool,
        interactive: bool,
        permissions: Permissions,
        model: Option<&str>,
    ) -> AgentCommand {
        let mut args = Vec::new();

        if !interactive && !prompt.is_empty() {
            // `-p`/`--print` is cursor-agent's non-interactive flag; the prompt
            // is the positional argument (there is no `--message`/`--prompt`).
            args.push("-p".to_string());
            args.push(prompt.to_string());
        }

        if interactive {
            // Skip cursor's interactive "Workspace Trust Required" prompt: the
            // workspace is the sandbox's disposable clone, and that prompt can
            // leave the agent stuck when the panel fails to deliver the keypress.
            args.push("--trust".to_string());
        }

        match permissions {
            Permissions::AllowAll => {
                args.push("--force".to_string());
                if auto_mode {
                    args.push("--trust".to_string());
                    args.push("--approve-mcps".to_string());
                }
            }
            Permissions::AcceptEdits => {
                if auto_mode {
                    args.push("--trust".to_string());
                }
            }
            Permissions::Default => {}
        }

        if let Some(m) = model {
            args.push("--model".to_string());
            args.push(m.to_string());
        }

        AgentCommand {
            binary: "cursor-agent".to_string(),
            args,
        }
    }

    // ── OpenCode ────────────────────────────────────────────────────

    fn build_opencode(
        prompt: &str,
        interactive: bool,
        permissions: Permissions,
        model: Option<&str>,
    ) -> AgentCommand {
        let mut args = Vec::new();

        if !interactive {
            args.push("run".to_string());
            if !prompt.is_empty() {
                args.push(prompt.to_string());
            }
        }

        match permissions {
            Permissions::AllowAll => {
                args.push("--auto".to_string());
            }
            Permissions::AcceptEdits | Permissions::Default => {}
        }

        if let Some(m) = model {
            args.push("--model".to_string());
            args.push(m.to_string());
        }

        if interactive {
            return AgentCommand {
                binary: "opencode".to_string(),
                args,
            };
        }

        // Headless `opencode run` reads stdin when it is not a TTY, and the
        // runtime hands the agent a pipe — Bun's positioned read on a pipe fails
        // with `ESPIPE: invalid seek, pread`. Redirect the agent's stdin to
        // `/dev/null` through a shell wrapper; `"$@"` forwards the args verbatim.
        let mut wrapped = vec![
            "-c".to_string(),
            "exec \"$@\" < /dev/null".to_string(),
            "sh".to_string(),
            "opencode".to_string(),
        ];
        wrapped.extend(args);
        AgentCommand {
            binary: "sh".to_string(),
            args: wrapped,
        }
    }

    // ── Aider ───────────────────────────────────────────────────────

    fn build_aider(
        prompt: &str,
        interactive: bool,
        permissions: Permissions,
        model: Option<&str>,
    ) -> AgentCommand {
        let mut args = Vec::new();

        // Aider only loads CONVENTIONS.md when explicitly passed via --read;
        // it never auto-reads it. Load it unconditionally (interactive and
        // headless) so the agent always receives the skills/conventions.
        args.push("--read".to_string());
        args.push(format!("{}/.aider/CONVENTIONS.md", GUEST_HOME));

        if !interactive {
            if !prompt.is_empty() {
                args.push("--message".to_string());
                args.push(prompt.to_string());
            }
            args.push("--yes".to_string());
            // Aider auto-commits by default; disable so the sandbox workspace
            // git history is not polluted with agent commits.
            args.push("--no-auto-commits".to_string());
        }

        if interactive {
            match permissions {
                Permissions::AllowAll | Permissions::AcceptEdits => {
                    args.push("--yes-always".to_string());
                }
                Permissions::Default => {}
            }
        }

        if let Some(m) = model {
            args.push("--model".to_string());
            args.push(m.to_string());
        }

        AgentCommand {
            binary: "aider".to_string(),
            args,
        }
    }

    // ── Gemini CLI ──────────────────────────────────────────────────

    fn build_gemini(
        prompt: &str,
        interactive: bool,
        permissions: Permissions,
        model: Option<&str>,
    ) -> AgentCommand {
        let mut args = Vec::new();

        if !interactive {
            args.push("-p".to_string());
            if !prompt.is_empty() {
                args.push(prompt.to_string());
            }
        }

        // Skip Gemini's folder-trust prompt; the workspace is the sandbox's
        // disposable clone, so there is nothing to confirm. Required for headless
        // (Gemini refuses to run in an untrusted dir), and harmless interactively.
        args.push("--skip-trust".to_string());

        match permissions {
            Permissions::AllowAll => {
                args.push("--approval-mode".to_string());
                args.push("yolo".to_string());
            }
            Permissions::AcceptEdits => {
                args.push("--approval-mode".to_string());
                args.push("auto_edit".to_string());
            }
            Permissions::Default => {}
        }

        if let Some(m) = model {
            args.push("--model".to_string());
            args.push(m.to_string());
        }

        if interactive {
            return AgentCommand {
                binary: "gemini".to_string(),
                args,
            };
        }
        // Headless `gemini -p` reads stdin when it is not a TTY. When that is
        // a console device that never ends (the Windows guest's virtio
        // console port), the pending read keeps Node alive after Gemini has
        // finished, so the sandbox never stops. It needs no stdin: give it
        // `/dev/null`.
        wrap_in_stdin_redirect("gemini", args)
    }

    // ── Crush ───────────────────────────────────────────────────────

    fn build_crush(
        prompt: &str,
        interactive: bool,
        permissions: Permissions,
        model: Option<&str>,
    ) -> AgentCommand {
        let mut args = Vec::new();

        if !interactive {
            args.push("run".to_string());
            if !prompt.is_empty() {
                args.push(prompt.to_string());
            }
        } else {
            // `--yolo` is a root-command flag (interactive TUI only).
            match permissions {
                Permissions::AllowAll => {
                    args.push("--yolo".to_string());
                }
                Permissions::AcceptEdits | Permissions::Default => {}
            }
        }

        if let Some(m) = model {
            args.push("--model".to_string());
            args.push(m.to_string());
        }

        AgentCommand {
            binary: "crush".to_string(),
            args,
        }
    }

    // ── Oh My OpenAgent (omo) ───────────────────────────────────────

    fn build_oh_my_openagent(
        prompt: &str,
        interactive: bool,
        permissions: Permissions,
        model: Option<&str>,
    ) -> AgentCommand {
        let mut args = Vec::new();
        if !interactive {
            args.push("-p".to_string());
            args.push("--no-session".to_string());
        }
        match permissions {
            Permissions::AllowAll => {
                args.push("--permission-preset".to_string());
                args.push("full-access".to_string());
            }
            Permissions::AcceptEdits => {
                args.push("--permission-preset".to_string());
                args.push("accept-edits".to_string());
            }
            Permissions::Default => {}
        }
        if let Some(m) = model {
            args.push("--model".to_string());
            args.push(m.to_string());
        }
        if !interactive && !prompt.is_empty() {
            args.push(prompt.to_string());
        }
        if interactive {
            return AgentCommand {
                binary: "omo".to_string(),
                args,
            };
        }
        wrap_in_stdin_redirect("omo", args)
    }

    // ── Oh My Codex (omx) ───────────────────────────────────────────

    fn build_oh_my_codex(
        prompt: &str,
        interactive: bool,
        permissions: Permissions,
        model: Option<&str>,
    ) -> AgentCommand {
        let mut args = Vec::new();
        if interactive {
            // `omx` defaults to a detached tmux leader whose authority handshake
            // fails under the sandbox's exec-agent PTY ("malformed detached
            // leader authority"). The panel already owns the PTY, so launch
            // Codex directly instead.
            args.push("--direct".to_string());
        } else {
            args.push("exec".to_string());
            args.push("--skip-git-repo-check".to_string());
            args.push("--json".to_string());
            match permissions {
                Permissions::AllowAll | Permissions::AcceptEdits => {
                    args.push("--dangerously-bypass-approvals-and-sandbox".to_string());
                }
                Permissions::Default => {}
            }
        }
        if let Some(m) = model {
            args.push("-m".to_string());
            args.push(m.to_string());
        }
        if !interactive && !prompt.is_empty() {
            args.push(prompt.to_string());
        }
        if interactive {
            match permissions {
                Permissions::AllowAll | Permissions::AcceptEdits => {
                    args.push("--yolo".to_string());
                }
                Permissions::Default => {}
            }
            return AgentCommand {
                binary: "omx".to_string(),
                args,
            };
        }
        wrap_in_stdin_redirect("omx", args)
    }

    // ── Oh My Claude (omc) ──────────────────────────────────────────

    fn build_oh_my_claude(
        prompt: &str,
        permissions: Permissions,
        interactive: bool,
        _model: Option<&str>,
    ) -> AgentCommand {
        if interactive {
            let mut args = vec!["launch".to_string()];
            match permissions {
                Permissions::AllowAll | Permissions::AcceptEdits => {
                    args.push("--madmax".to_string());
                }
                Permissions::Default => {}
            }
            return AgentCommand {
                binary: "omc".to_string(),
                args,
            };
        }
        let mut args = vec!["ask".to_string(), "claude".to_string()];
        match permissions {
            Permissions::AllowAll | Permissions::AcceptEdits => {
                args.insert(0, "--madmax".to_string());
            }
            Permissions::Default => {}
        }
        if !prompt.is_empty() {
            args.push(prompt.to_string());
        }
        wrap_in_stdin_redirect("omc", args)
    }
}

/// Wrap a headless agent invocation in a shell that redirects stdin to
/// `/dev/null`. Several agents (codex, opencode, omx) read additional input
/// from stdin when it is not a TTY, and the runtime hands the agent a pipe, so
/// without this they block. `"$@"` forwards the args verbatim.
fn wrap_in_stdin_redirect(bin: &str, args: Vec<String>) -> AgentCommand {
    let mut wrapped = vec![
        "-c".to_string(),
        "exec \"$@\" < /dev/null".to_string(),
        "sh".to_string(),
        bin.to_string(),
    ];
    wrapped.extend(args);
    AgentCommand {
        binary: "sh".to_string(),
        args: wrapped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_claude_command_default() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Claude,
            "",
            false,
            false,
            Permissions::Default,
            None,
        );
        assert_eq!(cmd.binary, "claude");
        // Print mode requires a prompt; without one claude runs bare (interactive),
        // so the stream-json output flags must not be emitted.
        assert!(!cmd.args.contains(&"--print".to_string()));
        assert!(!cmd.args.contains(&"--verbose".to_string()));
        assert!(!cmd.args.contains(&"--output-format".to_string()));
        assert!(!cmd
            .args
            .contains(&"--dangerously-skip-permissions".to_string()));
    }

    #[test]
    fn test_claude_command_allow_all() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Claude,
            "do something",
            false,
            false,
            Permissions::AllowAll,
            None,
        );
        assert!(cmd.args.contains(&"--print".to_string()));
        assert!(cmd.args.contains(&"do something".to_string()));
        assert!(cmd
            .args
            .contains(&"--dangerously-skip-permissions".to_string()));
    }

    #[test]
    fn test_claude_command_with_model() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Claude,
            "",
            false,
            false,
            Permissions::Default,
            Some("claude-sonnet-4-5-20250929"),
        );
        assert!(cmd.args.contains(&"--model".to_string()));
        assert!(cmd.args.contains(&"claude-sonnet-4-5-20250929".to_string()));
    }

    #[test]
    fn test_claude_headless_without_prompt_omits_print_flags() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Claude,
            "",
            false,
            false,
            Permissions::Default,
            None,
        );
        assert!(!cmd.args.contains(&"--print".to_string()));
        assert!(!cmd.args.contains(&"--output-format".to_string()));
    }

    #[test]
    fn test_codex_command() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Codex,
            "write tests",
            false,
            false,
            Permissions::Default,
            None,
        );
        assert_eq!(cmd.binary, "sh");
        assert_eq!(cmd.args[0], "-c");
        assert!(cmd.args.contains(&"exec".to_string()));
        assert!(cmd.args.contains(&"--skip-git-repo-check".to_string()));
        assert!(cmd.args.contains(&"write tests".to_string()));
    }

    #[test]
    fn test_codex_command_allow_all() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Codex,
            "",
            false,
            false,
            Permissions::AllowAll,
            None,
        );
        assert!(cmd
            .args
            .contains(&"--dangerously-bypass-approvals-and-sandbox".to_string()));
    }

    #[test]
    fn test_goose_command_with_prompt() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Goose,
            "do it",
            false,
            false,
            Permissions::Default,
            None,
        );
        assert_eq!(cmd.binary, "goose");
        assert!(cmd.args.contains(&"run".to_string()));
        assert!(cmd.args.contains(&"--text".to_string()));
        assert!(cmd.args.contains(&"do it".to_string()));
    }

    #[test]
    fn test_goose_command_no_prompt() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Goose,
            "",
            false,
            false,
            Permissions::Default,
            None,
        );
        assert_eq!(cmd.binary, "goose");
        assert!(
            !cmd.args.contains(&"configure".to_string()),
            "headless goose with empty prompt must not run `goose configure`, got {:?}",
            cmd.args
        );
    }

    #[test]
    fn test_cursor_command() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Cursor,
            "refactor this",
            false,
            false,
            Permissions::Default,
            None,
        );
        assert_eq!(cmd.binary, "cursor-agent");
        assert!(cmd.args.contains(&"-p".to_string()));
        assert!(cmd.args.contains(&"refactor this".to_string()));
    }

    #[test]
    fn test_cursor_command_auto_mode() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Cursor,
            "",
            true,
            false,
            Permissions::AllowAll,
            None,
        );
        assert!(cmd.args.contains(&"--trust".to_string()));
        assert!(cmd.args.contains(&"--approve-mcps".to_string()));
    }

    #[test]
    fn test_build_env_goose_allow_all() {
        let mut base = HashMap::new();
        base.insert("ANTHROPIC_API_KEY".to_string(), "sk-...".to_string());

        let env =
            AgentCommandBuilder::build_env(&AgentType::Goose, false, Permissions::AllowAll, &base);
        assert_eq!(env.get("GOOSE_MODE").unwrap(), "auto");
        assert_eq!(env.get("ANTHROPIC_API_KEY").unwrap(), "sk-...");
    }

    #[test]
    fn test_build_env_sets_writable_tmpdir() {
        // The guest rootfs is read-only, so TMPDIR must point at a writable dir.
        let env = AgentCommandBuilder::build_env(
            &AgentType::Goose,
            false,
            Permissions::Default,
            &HashMap::new(),
        );
        assert_eq!(
            env.get("TMPDIR").map(String::as_str),
            Some("/home/developer/.nanosandbox")
        );
    }

    #[test]
    fn test_build_env_tmpdir_override_wins() {
        let mut base = HashMap::new();
        base.insert("TMPDIR".to_string(), "/custom/tmp".to_string());
        let env =
            AgentCommandBuilder::build_env(&AgentType::Claude, false, Permissions::Default, &base);
        assert_eq!(env.get("TMPDIR").unwrap(), "/custom/tmp");
    }

    #[test]
    fn test_build_env_goose_accept_edits() {
        let base = HashMap::new();
        let env = AgentCommandBuilder::build_env(
            &AgentType::Goose,
            false,
            Permissions::AcceptEdits,
            &base,
        );
        assert_eq!(env.get("GOOSE_MODE").unwrap(), "smart_approve");
    }

    #[test]
    fn test_build_env_goose_default() {
        let base = HashMap::new();
        let env =
            AgentCommandBuilder::build_env(&AgentType::Goose, false, Permissions::Default, &base);
        assert!(!env.contains_key("GOOSE_MODE"));
    }

    #[test]
    fn test_build_env_non_goose() {
        let base = HashMap::new();
        let env =
            AgentCommandBuilder::build_env(&AgentType::Claude, false, Permissions::AllowAll, &base);
        assert!(!env.contains_key("GOOSE_MODE"));
    }

    #[test]
    fn test_build_env_cursor_disables_debug_log() {
        let base = HashMap::new();
        let env =
            AgentCommandBuilder::build_env(&AgentType::Cursor, false, Permissions::Default, &base);
        assert_eq!(
            env.get("CURSOR_AGENT_DISABLE_DEBUG_LOG")
                .map(String::as_str),
            Some("1")
        );
    }

    #[test]
    fn test_build_env_claude_sets_config_dir() {
        let base = HashMap::new();
        let env =
            AgentCommandBuilder::build_env(&AgentType::Claude, false, Permissions::Default, &base);
        assert_eq!(
            env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some("/home/developer/.claude")
        );
    }

    #[test]
    fn test_auto_mode_forces_allow_all() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Claude,
            "",
            true,
            false,
            Permissions::Default,
            None,
        );
        // auto_mode with Default permissions → effective AllowAll
        assert!(cmd
            .args
            .contains(&"--dangerously-skip-permissions".to_string()));
    }

    #[test]
    fn test_claude_interactive_omits_headless_flags() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Claude,
            "ignored prompt",
            false,
            true,
            Permissions::Default,
            None,
        );
        assert_eq!(cmd.binary, "claude");
        assert!(!cmd.args.contains(&"--print".to_string()));
        assert!(!cmd.args.contains(&"--verbose".to_string()));
        assert!(!cmd.args.contains(&"--output-format".to_string()));
        assert!(!cmd.args.contains(&"ignored prompt".to_string()));
    }

    #[test]
    fn test_claude_interactive_keeps_permission_and_model() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Claude,
            "",
            false,
            true,
            Permissions::AllowAll,
            Some("claude-sonnet-4-5-20250929"),
        );
        assert!(cmd
            .args
            .contains(&"--dangerously-skip-permissions".to_string()));
        assert!(cmd.args.contains(&"--model".to_string()));
        assert!(cmd.args.contains(&"claude-sonnet-4-5-20250929".to_string()));
        assert!(!cmd.args.contains(&"--print".to_string()));
    }

    /// The codex argv of an interactive codex command (after its `sh -c`
    /// wrapper and `codex`).
    fn interactive_codex_args(cmd: &AgentCommand) -> Vec<String> {
        assert_eq!(cmd.binary, "sh");
        assert_eq!(
            cmd.args[..4],
            [
                "-c".to_string(),
                CODEX_NO_PS_WRAPPER.to_string(),
                "sh".to_string(),
                "codex".to_string()
            ],
            "interactive codex runs through the no-ps wrapper"
        );
        cmd.args[4..].to_vec()
    }

    #[test]
    fn test_codex_interactive_is_bare_codex() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Codex,
            "ignored",
            false,
            true,
            Permissions::Default,
            None,
        );
        assert!(
            interactive_codex_args(&cmd).is_empty(),
            "interactive codex must be bare `codex` (not `codex exec`), got {:?}",
            cmd.args
        );
    }

    #[test]
    fn test_codex_interactive_adds_no_daemon_only_without_ps() {
        // The wrapper keeps the args verbatim and appends `--no-daemon` (a
        // flag of the interactive CLI and of `codex resume`) only when `ps`
        // is missing; `exec` replaces the shell with codex.
        assert_eq!(
            CODEX_NO_PS_WRAPPER,
            r#"command -v ps >/dev/null 2>&1 || set -- "$@" --no-daemon; exec "$@""#
        );
        // Headless `codex exec` has no `--no-daemon` and is unchanged.
        let headless = AgentCommandBuilder::build(
            &AgentType::Codex,
            "do it",
            false,
            false,
            Permissions::Default,
            None,
        );
        assert_eq!(headless.args[1], "exec \"$@\" < /dev/null");
        assert!(!headless.args.iter().any(|a| a.contains("--no-daemon")));
    }

    #[test]
    fn test_codex_interactive_resume() {
        let cmd = AgentCommandBuilder::build_with_session(
            &AgentType::Codex,
            "ignored",
            false,
            true,
            Permissions::Default,
            None,
            Some("sess-1"),
        );
        assert_eq!(
            interactive_codex_args(&cmd),
            vec!["resume".to_string(), "sess-1".to_string()]
        );
    }

    #[test]
    fn test_codex_headless_resume() {
        let cmd = AgentCommandBuilder::build_with_session(
            &AgentType::Codex,
            "continue the task",
            false,
            false,
            Permissions::Default,
            None,
            Some("sess-1"),
        );
        assert_eq!(cmd.binary, "sh");
        assert!(cmd.args.contains(&"exec".to_string()));
        assert!(cmd.args.contains(&"resume".to_string()));
        assert!(cmd.args.contains(&"sess-1".to_string()));
        assert_eq!(cmd.args.last().unwrap(), "continue the task");

        let idx_exec = cmd.args.iter().position(|a| a == "exec").unwrap();
        let idx_skip = cmd
            .args
            .iter()
            .position(|a| a == "--skip-git-repo-check")
            .unwrap();
        let idx_json = cmd.args.iter().position(|a| a == "--json").unwrap();
        let idx_resume = cmd.args.iter().position(|a| a == "resume").unwrap();
        assert!(
            idx_resume > idx_exec && idx_resume > idx_skip && idx_resume > idx_json,
            "resume must come after exec-only flags, got {:?}",
            cmd.args
        );
    }

    #[test]
    fn test_codex_headless_resume_with_model_and_permissions() {
        let cmd = AgentCommandBuilder::build_with_session(
            &AgentType::Codex,
            "continue",
            false,
            false,
            Permissions::AllowAll,
            Some("gpt-5"),
            Some("sess-1"),
        );
        assert!(cmd
            .args
            .contains(&"--dangerously-bypass-approvals-and-sandbox".to_string()));
        assert!(cmd.args.contains(&"--model".to_string()));
        assert!(cmd.args.contains(&"gpt-5".to_string()));
        assert!(cmd.args.contains(&"resume".to_string()));
        assert!(cmd.args.contains(&"sess-1".to_string()));
        assert_eq!(cmd.args.last().unwrap(), "continue");
    }

    #[test]
    fn test_goose_interactive_uses_session() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Goose,
            "ignored",
            false,
            true,
            Permissions::Default,
            None,
        );
        assert_eq!(cmd.binary, "sh");
        assert_eq!(
            cmd.args,
            vec![
                "-c".to_string(),
                GOOSE_INTERACTIVE_SCRIPT.to_string(),
                "sh".to_string(),
                "goose".to_string(),
                "session".to_string(),
            ]
        );
    }

    #[test]
    fn test_goose_interactive_configures_only_without_a_provider() {
        assert_eq!(
            GOOSE_INTERACTIVE_SCRIPT.to_string(),
            r#"if [ -z "$GOOSE_PROVIDER" ] && ! grep -qs '^GOOSE_PROVIDER:' "$HOME/.config/goose/config.yaml"; then goose configure; fi; exec "$@""#
        );
        // Headless never runs `goose configure`.
        for prompt in ["", "do it"] {
            let cmd = AgentCommandBuilder::build(
                &AgentType::Goose,
                prompt,
                false,
                false,
                Permissions::Default,
                None,
            );
            assert_eq!(cmd.binary, "goose");
            assert!(!cmd.args.iter().any(|a| a.contains("configure")));
        }
    }

    #[test]
    fn test_cursor_interactive_omits_message() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Cursor,
            "ignored",
            false,
            true,
            Permissions::Default,
            None,
        );
        assert!(!cmd.args.contains(&"-p".to_string()));
        assert!(!cmd.args.contains(&"ignored".to_string()));
        assert!(
            cmd.args.contains(&"--trust".to_string()),
            "interactive cursor must pass --trust to skip the workspace-trust prompt, got {:?}",
            cmd.args
        );
    }

    #[test]
    fn test_auto_mode_suppresses_interactive() {
        // interactive is ignored when auto_mode is on (headless wins).
        let cmd = AgentCommandBuilder::build(
            &AgentType::Claude,
            "task",
            true,
            true,
            Permissions::Default,
            None,
        );
        assert!(cmd.args.contains(&"--print".to_string()));
        assert!(cmd.args.contains(&"--output-format".to_string()));
    }

    #[test]
    fn test_opencode_headless() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Opencode,
            "do it",
            false,
            false,
            Permissions::Default,
            None,
        );
        assert_eq!(cmd.binary, "sh");
        assert_eq!(
            cmd.args,
            vec![
                "-c".to_string(),
                "exec \"$@\" < /dev/null".to_string(),
                "sh".to_string(),
                "opencode".to_string(),
                "run".to_string(),
                "do it".to_string(),
            ]
        );
    }

    #[test]
    fn test_opencode_interactive_is_bare() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Opencode,
            "ignored",
            false,
            true,
            Permissions::Default,
            None,
        );
        assert_eq!(cmd.binary, "opencode");
        assert!(
            cmd.args.is_empty(),
            "interactive opencode must be bare `opencode`, got {:?}",
            cmd.args
        );
    }

    #[test]
    fn test_opencode_allow_all_adds_auto() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Opencode,
            "do it",
            false,
            false,
            Permissions::AllowAll,
            None,
        );
        assert!(cmd.args.contains(&"--auto".to_string()));
    }

    #[test]
    fn test_aider_headless() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Aider,
            "do it",
            false,
            false,
            Permissions::Default,
            None,
        );
        assert_eq!(cmd.binary, "aider");
        assert!(cmd.args.contains(&"--read".to_string()));
        assert!(cmd
            .args
            .contains(&format!("{}/.aider/CONVENTIONS.md", GUEST_HOME)));
        assert!(cmd.args.contains(&"--message".to_string()));
        assert!(cmd.args.contains(&"do it".to_string()));
        assert!(cmd.args.contains(&"--yes".to_string()));
        assert!(cmd.args.contains(&"--no-auto-commits".to_string()));
    }

    #[test]
    fn test_aider_interactive_loads_conventions() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Aider,
            "ignored",
            false,
            true,
            Permissions::Default,
            None,
        );
        assert_eq!(cmd.binary, "aider");
        assert_eq!(
            cmd.args,
            vec![
                "--read".to_string(),
                format!("{}/.aider/CONVENTIONS.md", GUEST_HOME),
            ],
            "interactive aider must load CONVENTIONS.md via --read"
        );
    }

    #[test]
    fn test_aider_loads_conventions_read_flag() {
        for interactive in [true, false] {
            let cmd = AgentCommandBuilder::build(
                &AgentType::Aider,
                "do it",
                false,
                interactive,
                Permissions::Default,
                None,
            );
            assert_eq!(cmd.binary, "aider");
            assert!(
                cmd.args.contains(&"--read".to_string()),
                "aider (interactive={interactive}) must pass --read"
            );
            assert!(
                cmd.args
                    .contains(&format!("{}/.aider/CONVENTIONS.md", GUEST_HOME)),
                "aider (interactive={interactive}) must pass the CONVENTIONS.md path"
            );
        }
    }

    #[test]
    fn test_gemini_headless() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Gemini,
            "do it",
            false,
            false,
            Permissions::Default,
            None,
        );
        assert_eq!(cmd.binary, "sh");
        assert_eq!(
            cmd.args,
            vec![
                "-c".to_string(),
                "exec \"$@\" < /dev/null".to_string(),
                "sh".to_string(),
                "gemini".to_string(),
                "-p".to_string(),
                "do it".to_string(),
                "--skip-trust".to_string()
            ],
            "headless gemini runs with stdin from /dev/null"
        );
    }

    #[test]
    fn test_gemini_interactive_skips_trust() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Gemini,
            "ignored",
            false,
            true,
            Permissions::Default,
            None,
        );
        assert_eq!(cmd.binary, "gemini");
        assert_eq!(
            cmd.args,
            vec!["--skip-trust".to_string()],
            "interactive gemini must pass --skip-trust to skip the folder-trust prompt"
        );
    }

    #[test]
    fn test_gemini_allow_all_adds_yolo() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Gemini,
            "do it",
            false,
            false,
            Permissions::AllowAll,
            None,
        );
        assert!(cmd.args.contains(&"--approval-mode".to_string()));
        assert!(cmd.args.contains(&"yolo".to_string()));
    }

    #[test]
    fn test_crush_headless() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Crush,
            "do it",
            false,
            false,
            Permissions::Default,
            None,
        );
        assert_eq!(cmd.binary, "crush");
        assert_eq!(cmd.args, vec!["run".to_string(), "do it".to_string()]);
    }

    #[test]
    fn test_crush_interactive_is_bare() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Crush,
            "ignored",
            false,
            true,
            Permissions::Default,
            None,
        );
        assert_eq!(cmd.binary, "crush");
        assert!(
            cmd.args.is_empty(),
            "interactive crush must be bare `crush`, got {:?}",
            cmd.args
        );
    }

    #[test]
    fn test_crush_interactive_allow_all_adds_yolo() {
        let cmd = AgentCommandBuilder::build(
            &AgentType::Crush,
            "",
            false,
            true,
            Permissions::AllowAll,
            None,
        );
        assert!(cmd.args.contains(&"--yolo".to_string()));
    }

    const GOOSE_SCRIPT: &str = r#"if [ -z "$GOOSE_PROVIDER" ] && ! grep -qs '^GOOSE_PROVIDER:' "$HOME/.config/goose/config.yaml"; then goose configure; fi; exec "$@""#;

    #[test]
    fn test_all_agents_interactive_and_headless_argv() {
        /// (agent, interactive bin, interactive argv, headless bin, headless argv)
        type Case<'a> = (AgentType, &'a str, &'a [&'a str], &'a str, &'a [&'a str]);
        let cases: &[Case] = &[
            (
                AgentType::Claude,
                "claude",
                &[],
                "claude",
                &["--print", "do it"],
            ),
            (
                AgentType::Codex,
                "sh",
                &["-c", CODEX_NO_PS_WRAPPER, "sh", "codex"],
                "sh",
                &["exec", "--skip-git-repo-check", "do it"],
            ),
            (
                AgentType::Goose,
                "sh",
                &["-c", GOOSE_SCRIPT, "sh", "goose", "session"],
                "goose",
                &["run", "--text", "do it"],
            ),
            (
                AgentType::Cursor,
                "cursor-agent",
                &["--trust"],
                "cursor-agent",
                &["-p", "do it"],
            ),
            (
                AgentType::Opencode,
                "opencode",
                &[],
                "sh",
                &[
                    "-c",
                    "exec \"$@\" < /dev/null",
                    "sh",
                    "opencode",
                    "run",
                    "do it",
                ],
            ),
            (
                AgentType::Aider,
                "aider",
                &["--read", "/home/developer/.aider/CONVENTIONS.md"],
                "aider",
                &[
                    "--read",
                    "/home/developer/.aider/CONVENTIONS.md",
                    "--message",
                    "do it",
                    "--yes",
                    "--no-auto-commits",
                ],
            ),
            (
                AgentType::Gemini,
                "gemini",
                &["--skip-trust"],
                "sh",
                &["gemini", "-p", "do it"],
            ),
            (AgentType::Crush, "crush", &[], "crush", &["run", "do it"]),
            (
                AgentType::OhMyOpenAgent,
                "omo",
                &[],
                "sh",
                &["-p", "--no-session", "do it"],
            ),
            (
                AgentType::OhMyCodex,
                "omx",
                &["--direct"],
                "sh",
                &["exec", "--skip-git-repo-check", "--json", "do it"],
            ),
            (
                AgentType::OhMyClaude,
                "omc",
                &["launch"],
                "sh",
                &["ask", "claude", "do it"],
            ),
        ];

        assert_eq!(
            cases.len(),
            AgentType::ALL.len(),
            "table must cover every agent in AgentType::ALL"
        );

        for (agent_type, interactive_binary, interactive_args, headless_binary, headless_args) in
            cases.iter().copied()
        {
            let interactive_cmd = AgentCommandBuilder::build(
                &agent_type,
                "ignored prompt",
                false,
                true,
                Permissions::Default,
                None,
            );
            assert_eq!(
                interactive_cmd.binary, interactive_binary,
                "interactive binary for {:?}",
                agent_type
            );
            assert_eq!(
                interactive_cmd.args,
                interactive_args
                    .iter()
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>(),
                "interactive argv for {:?} must be the agent's TUI",
                agent_type,
            );

            let headless_cmd = AgentCommandBuilder::build(
                &agent_type,
                "do it",
                false,
                false,
                Permissions::Default,
                None,
            );
            assert_eq!(
                headless_cmd.binary, headless_binary,
                "headless binary for {:?}",
                agent_type
            );
            for arg in headless_args {
                assert!(
                    headless_cmd.args.contains(&arg.to_string()),
                    "headless argv for {:?} should contain {:?}, got {:?}",
                    agent_type,
                    arg,
                    headless_cmd.args,
                );
            }
        }
    }

    #[test]
    fn test_codex_interactive_permissions_add_bypass() {
        let allow = AgentCommandBuilder::build(
            &AgentType::Codex,
            "",
            false,
            true,
            Permissions::AllowAll,
            None,
        );
        assert!(
            interactive_codex_args(&allow)
                .contains(&"--dangerously-bypass-approvals-and-sandbox".to_string()),
            "codex allow-all must bypass approvals, got {:?}",
            allow.args
        );

        let accept = AgentCommandBuilder::build(
            &AgentType::Codex,
            "",
            false,
            true,
            Permissions::AcceptEdits,
            None,
        );
        assert_eq!(
            interactive_codex_args(&accept),
            vec![
                "-a".to_string(),
                "on-request".to_string(),
                "-s".to_string(),
                "workspace-write".to_string()
            ],
            "codex accept-edits must auto-accept workspace writes, got {:?}",
            accept.args
        );

        let default = AgentCommandBuilder::build(
            &AgentType::Codex,
            "",
            false,
            true,
            Permissions::Default,
            None,
        );
        assert!(
            interactive_codex_args(&default).is_empty(),
            "codex default interactive must stay bare, got {:?}",
            default.args
        );
    }

    #[test]
    fn test_gemini_permissions_add_approval_mode() {
        let allow = AgentCommandBuilder::build(
            &AgentType::Gemini,
            "",
            false,
            true,
            Permissions::AllowAll,
            None,
        );
        assert!(
            allow
                .args
                .windows(2)
                .any(|w| w == ["--approval-mode".to_string(), "yolo".to_string()]),
            "gemini allow-all must use yolo, got {:?}",
            allow.args
        );

        let accept = AgentCommandBuilder::build(
            &AgentType::Gemini,
            "",
            false,
            true,
            Permissions::AcceptEdits,
            None,
        );
        assert!(
            accept
                .args
                .windows(2)
                .any(|w| w == ["--approval-mode".to_string(), "auto_edit".to_string()]),
            "gemini accept-edits must use auto_edit, got {:?}",
            accept.args
        );

        let default = AgentCommandBuilder::build(
            &AgentType::Gemini,
            "",
            false,
            true,
            Permissions::Default,
            None,
        );
        assert!(
            !default.args.contains(&"--approval-mode".to_string()),
            "gemini default must not set an approval mode, got {:?}",
            default.args
        );
    }

    #[test]
    fn test_aider_interactive_permissions_add_yes_always() {
        for permissions in [Permissions::AllowAll, Permissions::AcceptEdits] {
            let cmd =
                AgentCommandBuilder::build(&AgentType::Aider, "", false, true, permissions, None);
            assert!(
                cmd.args.contains(&"--yes-always".to_string()),
                "aider interactive {:?} must auto-confirm, got {:?}",
                permissions,
                cmd.args
            );
        }
    }

    #[test]
    fn test_omx_interactive_permissions_add_yolo() {
        for permissions in [Permissions::AllowAll, Permissions::AcceptEdits] {
            let cmd = AgentCommandBuilder::build(
                &AgentType::OhMyCodex,
                "",
                false,
                true,
                permissions,
                None,
            );
            assert_eq!(cmd.binary, "omx");
            assert!(
                cmd.args.contains(&"--yolo".to_string()),
                "omx interactive {:?} must be yolo, got {:?}",
                permissions,
                cmd.args
            );
        }
        let default = AgentCommandBuilder::build(
            &AgentType::OhMyCodex,
            "",
            false,
            true,
            Permissions::Default,
            None,
        );
        assert_eq!(
            default.args,
            vec!["--direct".to_string()],
            "omx interactive must always launch direct (no detached tmux)"
        );
    }

    #[test]
    fn test_omc_permissions_add_madmax_in_both_modes() {
        let interactive = AgentCommandBuilder::build(
            &AgentType::OhMyClaude,
            "",
            false,
            true,
            Permissions::AllowAll,
            None,
        );
        assert_eq!(interactive.binary, "omc");
        assert_eq!(
            interactive.args,
            vec!["launch".to_string(), "--madmax".to_string()]
        );

        let headless = AgentCommandBuilder::build(
            &AgentType::OhMyClaude,
            "do it",
            false,
            false,
            Permissions::AllowAll,
            None,
        );
        assert_eq!(headless.binary, "sh");
        assert_eq!(
            &headless.args[3..7],
            &["omc", "--madmax", "ask", "claude"],
            "omc headless must put --madmax before the subcommand, got {:?}",
            headless.args
        );

        let default = AgentCommandBuilder::build(
            &AgentType::OhMyClaude,
            "do it",
            false,
            false,
            Permissions::Default,
            None,
        );
        assert_eq!(
            &default.args[3..6],
            &["omc", "ask", "claude"],
            "omc default headless must not add --madmax, got {:?}",
            default.args
        );
    }

    #[test]
    fn test_oh_my_openagent_permissions_add_preset() {
        let allow = AgentCommandBuilder::build(
            &AgentType::OhMyOpenAgent,
            "",
            false,
            true,
            Permissions::AllowAll,
            None,
        );
        assert_eq!(
            allow.args,
            vec!["--permission-preset".to_string(), "full-access".to_string()]
        );

        let accept = AgentCommandBuilder::build(
            &AgentType::OhMyOpenAgent,
            "",
            false,
            true,
            Permissions::AcceptEdits,
            None,
        );
        assert_eq!(
            accept.args,
            vec![
                "--permission-preset".to_string(),
                "accept-edits".to_string()
            ]
        );

        let default = AgentCommandBuilder::build(
            &AgentType::OhMyOpenAgent,
            "",
            false,
            true,
            Permissions::Default,
            None,
        );
        assert!(
            default.args.is_empty(),
            "omO default interactive must stay bare, got {:?}",
            default.args
        );

        let headless_allow = AgentCommandBuilder::build(
            &AgentType::OhMyOpenAgent,
            "do it",
            false,
            false,
            Permissions::AllowAll,
            None,
        );
        assert!(
            headless_allow
                .args
                .windows(2)
                .any(|w| w == ["--permission-preset".to_string(), "full-access".to_string()]),
            "omO headless allow-all must pass full-access, got {:?}",
            headless_allow.args
        );
    }
}
