/// Failures of the sign-in broker, worded for the person using the app.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BrokerError {
    #[error("The server's sign-in details can't be read: {0}")]
    Discovery(String),
    #[error("The app couldn't register itself with the server: {0}")]
    Registration(String),
    #[error("Sign-in didn't finish: {0}")]
    SignIn(String),
    #[error("The server's sign-in token can't be used: {0}")]
    Token(String),
    #[error("The sign-in is no longer valid: {0}")]
    Revoked(String),
    #[error("The server can't be reached: {0}")]
    Http(String),
}

/// Longest server-written text kept in an error.
const MAX_SERVER_TEXT: usize = 200;

/// Server-written text made fit for an error the app shows: every value in
/// `secrets` (what the app just sent: a code, a refresh token, a client
/// secret, a verifier) replaced, control characters dropped, at most
/// 200 characters. A server that echoes a request back can't put a token
/// into the UI or a log this way.
pub(crate) fn server_text(text: &str, secrets: &[&str]) -> String {
    let mut s = text.to_string();
    for secret in secrets.iter().filter(|v| v.len() >= 4) {
        s = s.replace(secret, "[hidden]");
    }
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    if s.chars().count() > MAX_SERVER_TEXT {
        let cut: String = s.chars().take(MAX_SERVER_TEXT).collect();
        format!("{cut}…")
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::server_text;

    #[test]
    fn server_text_hides_what_was_sent_and_is_short() {
        assert_eq!(
            server_text(
                "bad code abcd1234 for client\nshh-secret",
                &["abcd1234", "shh-secret"]
            ),
            "bad code [hidden] for client[hidden]"
        );
        let long = "x".repeat(500);
        assert_eq!(server_text(&long, &[]).chars().count(), 201);
        // Short values are not replaced (they'd hide ordinary words).
        assert_eq!(server_text("no ab here", &["ab"]), "no ab here");
    }
}
