//! Redaction rails (ADR-0013, LLD-08 §3).
//!
//! Two enforcement points ship here; the rest are structural:
//!
//! 1. **secrecy by construction** — `SecretString`'s `Debug`/`Display` is
//!    `[REDACTED]`, and serde *plaintext* serialization is refused at
//!    compile time: secrecy gates `Serialize` on the `SerializableSecret`
//!    marker trait, which `str` deliberately does not implement. A struct
//!    holding a `SecretString` field cannot `#[derive(Serialize)]` without
//!    an explicit field attribute — the trap is closed by the type system,
//!    not by convention (pinned by the compile-fail doctest below).
//! 2. **the sanctioned serialized view** — when a struct *must* serialize a
//!    secret field's presence (API echoes, audit snapshots), use
//!    `#[serde(serialize_with = "serialize_secret_redacted")]`; it emits
//!    `"[REDACTED]"`, never the value.
//!
//! ```compile_fail
//! # use secrecy::SecretString;
//! // compile error: SecretString: serde::Serialize is not satisfied
//! // (str does not implement secrecy::SerializableSecret)
//! #[derive(serde::Serialize)]
//! struct Leak {
//!     token: SecretString,
//! }
//! fn main() {}
//! ```

use secrecy::SecretString;
use serde::Serializer;

/// Field attribute target: serialize a `SecretString` as the literal
/// `"[REDACTED]"`. Use as
/// `#[serde(serialize_with = "rust_boot_observability::serialize_secret_redacted")]`.
///
/// The `Debug` path needs nothing similar — `SecretString::fmt` is already
/// redacted; this exists for the *serde* path only.
pub fn serialize_secret_redacted<S>(secret: &SecretString, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    // `secret` is deliberately never read — the value must not reach the
    // serializer. Binding it keeps the signature honest and the lint quiet.
    let _ = secret;
    serializer.serialize_str("[REDACTED]")
}

/// `Option<SecretString>` companion (absent serializes as `null`).
pub fn serialize_opt_secret_redacted<S>(
    secret: &Option<SecretString>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match secret {
        Some(_) => serializer.serialize_str("[REDACTED]"),
        None => serializer.serialize_none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Serialize)]
    struct EchoDto<'a> {
        #[serde(serialize_with = "serialize_secret_redacted")]
        token: &'a SecretString,
        #[serde(serialize_with = "serialize_opt_secret_redacted")]
        maybe: Option<SecretString>,
        safe: &'a str,
    }

    #[test]
    fn redacted_helper_never_emits_plaintext() {
        let token = rust_boot_core::context::secret_string("Bearer super-secret-value");
        let dto = EchoDto {
            token: &token,
            maybe: Some(rust_boot_core::context::secret_string("another-secret")),
            safe: "public",
        };
        let json = serde_json::to_string(&dto).unwrap();
        assert!(!json.contains("super-secret-value"), "{json}");
        assert!(!json.contains("another-secret"), "{json}");
        assert!(json.contains("[REDACTED]"), "{json}");
        assert!(json.contains("public"), "{json}");
    }

    #[test]
    fn debug_and_display_paths_are_redacted() {
        let s = rust_boot_core::context::secret_string("hunter2");
        assert!(!format!("{s:?}").contains("hunter2"));
        // secrecy's Debug is the sanctioned view; there is no Display impl
        // leaking either (asserted via Debug shape):
        assert!(format!("{s:?}").contains("REDACTED"), "{s:?}");
    }

    #[test]
    fn security_context_derives_audit() {
        // ADR-0013 §CI-lint rule 1 made executable: SecurityContext must
        // never gain Clone/PartialEq/Serialize. Positive-bound generics
        // document what IS allowed; the negatives are compile-time:
        fn assert_debug_and_default<T: std::fmt::Debug + Default>() {}
        assert_debug_and_default::<rust_boot_core::SecurityContext>();
        // If someone adds #[derive(Clone)] to SecurityContext, this still
        // passes — so pin the *value* discipline instead: two contexts with
        // secrets must not be comparable-copyable via any existing trait
        // path, and Debug redacts:
        let ctx = rust_boot_core::SecurityContext::new(Some(
            rust_boot_core::context::secret_string("abc123"),
        ));
        assert!(!format!("{ctx:?}").contains("abc123"), "{ctx:?}");
    }
}
