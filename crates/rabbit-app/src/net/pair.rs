//! Pairing a browser with a rabbitd (web client): the link
//! `https://<host>/pair#<code>` and `POST /pair` `{code, name}` →
//! `{token}` or `{error}`. Pure functions; `web` does the IO.

use serde_json::Value;

/// The one-time code of a pairing link, from the address bar's path and
/// fragment.
pub fn code(path: &str, hash: &str) -> Option<String> {
    let code = hash.strip_prefix('#').unwrap_or(hash);
    (path.trim_end_matches('/') == "/pair" && !code.is_empty()).then(|| code.to_owned())
}

/// The body of `POST /pair`.
pub fn request_body(code: &str, name: &str) -> Vec<u8> {
    serde_json::json!({ "code": code, "name": name })
        .to_string()
        .into_bytes()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Token(String),
    /// `expired`, `used` or `invalid`: this link will never work.
    DeadLink,
    /// `rate_limited`: the link may still work later.
    RateLimited,
    /// Anything else (a server error, a proxy's page).
    Unexpected,
}

pub fn answer(status: u16, body: &[u8]) -> Answer {
    let body: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let field = |name| body.get(name).and_then(Value::as_str);
    match (status, field("token"), field("error")) {
        (200, Some(token), _) if !token.is_empty() => Answer::Token(token.to_owned()),
        (400..500, _, Some("expired" | "used" | "invalid")) => Answer::DeadLink,
        (400..500, _, Some("rate_limited")) => Answer::RateLimited,
        _ => Answer::Unexpected,
    }
}

/// What to call this device until the owner types something else.
pub fn device_name(user_agent: &str) -> &'static str {
    let has = |part| user_agent.contains(part);
    if has("iPhone") {
        "iPhone"
    } else if has("iPad") {
        "iPad"
    } else if has("Android") {
        if has("Mobile") {
            "Android 폰"
        } else {
            "Android 태블릿"
        }
    } else if has("Macintosh") {
        "Mac"
    } else if has("Windows") {
        "Windows PC"
    } else {
        "브라우저"
    }
}

/// `mac-studio.tail1a2b.ts.net` → `mac-studio`; an address stays whole.
pub fn machine(hostname: &str) -> &str {
    if hostname.parse::<std::net::IpAddr>().is_ok() || hostname.starts_with('[') {
        return hostname;
    }
    hostname.split('.').next().unwrap_or(hostname)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        assert_eq!(code("/pair", "#k7Qm-_9").as_deref(), Some("k7Qm-_9"));
        assert_eq!(code("/pair/", "#a").as_deref(), Some("a"));
        assert_eq!(code("/pair", ""), None);
        assert_eq!(code("/pair", "#"), None);
        assert_eq!(code("/", "#a"), None);
    }

    #[test]
    fn answers() {
        assert_eq!(
            answer(200, br#"{"token":"abc"}"#),
            Answer::Token("abc".into())
        );
        for error in ["expired", "used", "invalid"] {
            let body = format!(r#"{{"error":"{error}"}}"#);
            assert_eq!(answer(410, body.as_bytes()), Answer::DeadLink);
        }
        assert_eq!(
            answer(429, br#"{"error":"rate_limited"}"#),
            Answer::RateLimited
        );
        assert_eq!(answer(200, br#"{"token":""}"#), Answer::Unexpected);
        assert_eq!(answer(502, b"<html>bad gateway"), Answer::Unexpected);
        // A server error is no verdict on the link.
        assert_eq!(answer(500, br#"{"error":"invalid"}"#), Answer::Unexpected);
    }

    #[test]
    fn names() {
        let iphone = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) Safari";
        assert_eq!(device_name(iphone), "iPhone");
        let android = "Mozilla/5.0 (Linux; Android 10; K) Chrome Mobile Safari";
        assert_eq!(device_name(android), "Android 폰");
        assert_eq!(machine("mac-studio.tail1a2b.ts.net"), "mac-studio");
        assert_eq!(machine("127.0.0.1"), "127.0.0.1");
        assert_eq!(machine("localhost"), "localhost");
    }
}
