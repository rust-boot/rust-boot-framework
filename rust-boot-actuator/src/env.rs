//! `/env` config view with secret-key redaction (ADR-0013, LLD-05 §4).
//!
//! The merged figment snapshot is surfaced as JSON with **deny-list
//! redaction**: any object key whose lowercase name *contains* one of the
//! secret patterns has its value (entire subtree) replaced with
//! `"[REDACTED]"`. Deliberately substring-based (catches `apiKey`,
//! `db.password`, `aws-secret-access-key`, `Authorization`) — over-masking
//! a benign `monkey-keys` entry is the lesser harm versus leaking a
//! credential through an unexpected spelling.
//!
//! Note this redacts *config* secrets by key-name heuristic; typed
//! `SecretString` values never reach here at all — they are `!Serialize`
//! by secrecy's marker gate (ADR-0013, verified in increment 8).
//!
//! String **values** are additionally scrubbed for embedded URL userinfo
//! (`postgres://user:hunter2@host` → `postgres://***@host`) — datasource
//! URLs are the most common way a password hides under a benign key.

/// Key-name patterns (lowercase substrings) considered secret-bearing —
/// mirrors Spring's `management.endpoint.env.keys-to-sanitize` defaults
/// (`password|secret|.*key.*|.*token.*|.*credentials.*`) plus
/// `authorization` (ADR-0013's list).
pub const SECRET_KEY_PATTERNS: &[&str] = &[
    "password",
    "secret",
    "token",
    "authorization",
    "credential",
    "key",
];

/// True when `key` (any casing, any separator style) contains a secret
/// pattern as a lowercase substring.
#[must_use]
pub fn is_secret_key(key: &str) -> bool {
    let folded = key.to_ascii_lowercase();
    SECRET_KEY_PATTERNS.iter().any(|p| folded.contains(p))
}

/// Mask `user:pass` userinfo in scheme URLs: everything between `://` and
/// the last `@` before the path separator. A userinfo with no `@` (plain
/// `scheme://host`) is untouched.
#[must_use]
pub fn scrub_url_userinfo(value: &str) -> String {
    let Some(scheme_end) = value.find("://") else {
        return value.to_owned();
    };
    let after = &value[scheme_end + 3..];
    // The authority ends at the first '/', '?' or '#'.
    let authority_end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let authority = &after[..authority_end];
    match authority.rfind('@') {
        Some(at) => {
            let (_, rest) = after.split_at(authority_end);
            format!("{}://***{}{}", &value[..scheme_end], &authority[at..], rest)
        }
        None => value.to_owned(),
    }
}

/// Recursively redact secret-shaped entries from a config JSON tree.
pub fn redact(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.into_iter()
                .map(|(k, v)| {
                    let out = if is_secret_key(&k) {
                        serde_json::Value::String("[REDACTED]".into())
                    } else {
                        redact(v)
                    };
                    (k, out)
                })
                .collect(),
        ),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(redact).collect())
        }
        serde_json::Value::String(s) => {
            let scrubbed = scrub_url_userinfo(&s);
            if scrubbed == s {
                serde_json::Value::String(s)
            } else {
                serde_json::Value::String(scrubbed)
            }
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn redacts_classic_secret_keys() {
        let v = json!({
            "app": { "password": "hunter2", "name": "demo" },
            "db": { "url": "postgres://localhost", "credentials": { "user": "u", "token": "t" } },
        });
        let r = redact(v);
        assert_eq!(r["app"]["password"], "[REDACTED]");
        assert_eq!(r["app"]["name"], "demo");
        assert_eq!(r["db"]["url"], "postgres://localhost");
        assert_eq!(r["db"]["credentials"], json!("[REDACTED]"));
    }

    #[test]
    fn case_and_casing_insensitive() {
        for key in ["PASSWORD", "apiKey", "API-KEY", "api_key", "Authorization"] {
            let v = json!({ key: "x" });
            assert_eq!(redact(v)[key], "[REDACTED]", "{key}");
        }
    }

    #[test]
    fn aws_style_keys_redact() {
        let v = json!({ "aws-access-key-id": "AKIAX", "aws-secret-access-key": "ZZZ" });
        let r = redact(v);
        assert_eq!(r["aws-secret-access-key"], "[REDACTED]");
        // access-key-id alone: matches the "key-" pattern family
        assert_eq!(r["aws-access-key-id"], "[REDACTED]");
    }

    #[test]
    fn nested_subtrees_under_secret_keys_fully_masked() {
        let v = json!({ "token": { "value": "abc", "meta": "x" } });
        assert_eq!(redact(v)["token"], json!("[REDACTED]"));
    }

    #[test]
    fn arrays_are_walked() {
        let v = json!({ "users": [{ "name": "a", "password": "p" }] });
        let r = redact(v);
        assert_eq!(r["users"][0]["password"], "[REDACTED]");
        assert_eq!(r["users"][0]["name"], "a");
    }

    #[test]
    fn benign_keys_survive() {
        let v = json!({ "port": 8080, "log-filter": "info", "workers": 4, "service-name": "x" });
        let r = redact(v.clone());
        assert_eq!(r, v);
    }

    #[test]
    fn monkey_keys_overmask_is_accepted() {
        // Documented deny-list bias: an innocuous key containing "key"
        // masks too. Cheaper than a leak.
        assert!(is_secret_key("monkey-keys"));
        assert!(is_secret_key("keyboard"));
    }

    #[test]
    fn url_userinfo_scrubbed_under_benign_keys() {
        // The classic: `url` is not a secret key, but the value carries
        // the password.
        let v = json!({ "db": { "url": "postgres://admin:hunter2@pg:5432/app" } });
        let r = redact(v);
        let url = r["db"]["url"].as_str().unwrap();
        assert!(!url.contains("hunter2"), "{url}");
        assert!(url.starts_with("postgres://***@pg:5432/app"), "{url}");
    }

    #[test]
    fn url_without_userinfo_untouched() {
        for u in [
            "http://localhost:3000/x",
            "not a url",
            "postgres://host/db",
            "amqp://guest@host", // single-token userinfo still masked (it may be a user)
        ] {
            let v = json!({ "url": u });
            let r = redact(v)["url"].as_str().unwrap().to_owned();
            if u.contains('@') {
                assert!(r.contains("***"), "{r}");
            } else {
                assert_eq!(r, u);
            }
        }
    }
}
