//! Which files of a volume look like secrets, so that the user can be warned
//! before the volume leaves the device. By name alone: nothing is opened, so a file
//! listed here may hold no secret, and a secret in any other file is not found.
//! Nothing is removed: a file that is stripped from a volume is deleted for its
//! user (V14 of the design in nanosandboxai/cloud).
//!
//! **These are all the rules.** A name counts wherever it lies, a path where its
//! last folders are these.

/// A file with this name.
const NAMES: &[&str] = &[
    // Passwords and tokens of programs that fetch, push or publish.
    ".netrc",
    "_netrc",
    ".git-credentials",
    ".npmrc",
    ".yarnrc.yml",
    ".pypirc",
    ".pgpass",
    ".my.cnf",
    ".vault-token",
    ".htpasswd",
    // Settings of a project, where its keys are kept.
    ".env",
    ".envrc",
    // Private keys by their usual names.
    "id_rsa",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
    // What was typed into a shell or a database, passwords included.
    ".bash_history",
    ".zsh_history",
    ".ash_history",
    ".sh_history",
    ".history",
    ".python_history",
    ".node_repl_history",
    ".psql_history",
    ".mysql_history",
];

/// A file at the end of this path.
const PATHS: &[&str] = &[
    // The clouds, containers and clusters.
    ".aws/credentials",
    ".azure/msal_token_cache.json",
    ".azure/accessTokens.json",
    ".config/gcloud/credentials.db",
    ".config/gcloud/access_tokens.db",
    ".config/gcloud/application_default_credentials.json",
    ".docker/config.json",
    ".kube/config",
    ".terraform.d/credentials.tfrc.json",
    // Code hosts and package registries.
    ".config/gh/hosts.yml",
    ".config/glab-cli/config.yml",
    ".config/git/credentials",
    ".cargo/credentials.toml",
    ".gem/credentials",
    ".m2/settings.xml",
    // The agents' own sign-ins, which are not meant to be in a volume at all: an agent
    // that was started by hand, in the sandbox of another one, writes them there.
    // (`sandbox::deploy::agent_files` names them for each agent.)
    ".claude/.credentials.json",
    ".claude/.claude.json",
    ".claude.json",
    ".codex/auth.json",
    ".codex/.credentials.json",
    ".gemini/oauth_creds.json",
    ".gemini/gemini-credentials.json",
    ".gemini/mcp-oauth-tokens.json",
    ".gemini/a2a-oauth-tokens.json",
    ".config/goose/secrets.yaml",
    ".config/cursor/auth.json",
    ".local/share/opencode/auth.json",
    ".local/share/opencode/opencode.db",
    ".local/share/crush/crush.json",
    ".config/crush/crush.json",
    ".aider/oauth-keys.env",
    ".omo/agent/auth.json",
];

/// Any file directly in this folder, but for the names in [`HARMLESS`].
const FOLDERS: &[&str] = &[".ssh", ".aws/sso/cache", ".gnupg/private-keys-v1.d"];

/// A file whose name starts or ends like this.
const STARTS: &[&str] = &[".env."];
const ENDS: &[&str] = &[".pem", ".key", ".p12", ".pfx", ".jks", ".keystore"];

/// Never: public by their purpose, or templates without values.
const HARMLESS: &[&str] = &[
    "known_hosts",
    "known_hosts.old",
    "authorized_keys",
    ".env.example",
    ".env.sample",
    ".env.template",
    ".env.dist",
];

/// Folders of installed packages. They have thousands of files, test keys among
/// them, and none of the user's own.
const SKIPPED: &[&str] = &["node_modules", "site-packages"];

/// Whether the folder `name` is not looked into.
pub fn skipped(name: &[u8]) -> bool {
    SKIPPED.iter().any(|s| s.as_bytes() == name)
}

/// Whether the file at `path`, from the root of the volume, looks like a secret.
pub fn looks_secret(path: &[u8]) -> bool {
    let (folder, name) = match path.iter().rposition(|b| *b == b'/') {
        Some(at) => (&path[..at], &path[at + 1..]),
        None => (&b""[..], path),
    };
    let is = |all: &[&str], one: &[u8]| all.iter().any(|s| s.as_bytes() == one);
    if is(HARMLESS, name) || name.ends_with(b".pub") {
        return false;
    }
    is(NAMES, name)
        || PATHS.iter().any(|p| lies_at(path, p))
        || FOLDERS.iter().any(|f| lies_at(folder, f))
        || STARTS.iter().any(|s| name.starts_with(s.as_bytes()))
        || ENDS
            .iter()
            .any(|e| name.len() > e.len() && name.ends_with(e.as_bytes()))
}

/// Whether `path` ends with the whole names of `end`.
fn lies_at(path: &[u8], end: &str) -> bool {
    path.strip_suffix(end.as_bytes())
        .is_some_and(|before| before.is_empty() || before.ends_with(b"/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_found_by_their_place() {
        for yes in [
            ".ssh/id_ed25519",
            ".ssh/work",
            "backup/.ssh/work",
            ".aws/credentials",
            ".aws/sso/cache/0a1b.json",
            "shop/.env",
            "shop/.env.production",
            ".npmrc",
            ".bash_history",
            "keys/id_rsa",
            "certs/server.key",
            ".docker/config.json",
            ".codex/auth.json",
            ".claude.json",
            ".config/cursor/auth.json",
        ] {
            assert!(looks_secret(yes.as_bytes()), "{yes}");
        }
    }

    #[test]
    fn other_files_are_not() {
        for no in [
            ".ssh/id_ed25519.pub",
            ".ssh/known_hosts",
            ".ssh/sub/file",
            "x.ssh/file",
            "docker/config.json",
            "my.docker/config.json",
            "shop/.env.example",
            "environment",
            ".key",
            "keyboard",
            "src/main.rs",
            "",
        ] {
            assert!(!looks_secret(no.as_bytes()), "{no}");
        }
        assert!(looks_secret(b"\xff/.env"));
        assert!(skipped(b"node_modules") && !skipped(b"src"));
    }
}
