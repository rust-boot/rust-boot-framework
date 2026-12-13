//! The parsed bearer credential (ADR-0013).

use rust_boot_core::{ExposeSecret, SecretString};

use crate::AuthError;

/// A validated-scheme bearer credential: the `Authorization: Bearer <token>`
/// token, held as a [`SecretString`].
///
/// # Secret discipline (ADR-0013)
/// - `Debug` shows `Bearer { scheme: "…", token: [REDACTED] }` — the token
///   field's own `Debug` (secrecy's) redacts, and the scheme word is not
///   secret.
/// - `Clone`/`Copy`/`PartialEq` are intentionally **not** implemented: a
///   credential is not copied casually and never compared by value (which
///   would tempt a constant-time-bypass `.to_string() ==`). Use
///   [`token_secret`](Self::token_secret) and compare *inside* an app that
///   owns the verification decision — but the framework never validates
///   here (HLD-01 N5).
/// - The plaintext is reachable only through
///   [`ExposeSecret::expose_secret`] at [`token`](Self::token), an
///   explicitly auditable call site.
pub struct Bearer {
    /// The (lowercased) scheme word — never secret (`"bearer"`).
    scheme: String,
    /// The token, scheme prefix stripped.
    token: SecretString,
}

impl Bearer {
    /// Parse a raw `Authorization` header value (as stored by the core
    /// propagator into `SecurityContext`) into a bearer credential.
    ///
    /// Splits the scheme off the first whitespace run (RFC 7235), compares
    /// the scheme case-insensitively against `bearer`, and wraps the
    /// remainder as the token.
    pub fn from_authorization(raw: &SecretString) -> Result<Self, AuthError> {
        // One sanctioned expose, purely to split the non-secret scheme word
        // off the value. The token substring is then re-secured.
        Self::from_header_value(raw.expose_secret())
    }

    /// Parse a raw header **without** first re-securing it as a
    /// [`SecretString`] — the in-flight path used by
    /// [`Authenticator`](crate::Authenticator) implementations. The token is
    /// copied into a [`SecretString`] immediately, so it never lands in a
    /// plain `String`.
    pub fn from_header_value(raw: &str) -> Result<Self, AuthError> {
        let (scheme_word, rest) = match raw.split_once(char::is_whitespace) {
            Some((scheme, rest)) => (scheme.trim().to_ascii_lowercase(), rest.trim()),
            None => {
                // A single word: treat as scheme with no value → malformed
                // only if it looks like a scheme; an empty header is
                // already rejected upstream (extract filters empty).
                return Err(AuthError::Malformed);
            }
        };
        if scheme_word != "bearer" {
            // Preserve what they used for the scheme() accessor only if it is
            // a real scheme; never echo the token.
            return Err(if scheme_word.is_empty() {
                AuthError::Malformed
            } else {
                AuthError::UnsupportedScheme
            });
        }
        if rest.is_empty() {
            return Err(AuthError::Malformed);
        }
        Ok(Self {
            scheme: scheme_word,
            token: SecretString::from(rest.to_owned()),
        })
    }

    /// The lowercased scheme word (`"bearer"`). Not secret.
    #[must_use]
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// The token as an opaque handle. The sanctioned way to pass it onward
    /// without exposing; compare/serialize only via [`token`](Self::token).
    #[must_use]
    pub fn token_secret(&self) -> &SecretString {
        &self.token
    }

    /// The token plaintext — **auditable footgun**: exposes the credential.
    /// Only call at the exact use site (e.g. handing a token to an outbound
    /// header). Never log, store, or serialize the result.
    #[must_use]
    pub fn token(&self) -> &str {
        self.token.expose_secret()
    }
}

impl core::fmt::Debug for Bearer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // SecretString's own Debug redacts; scheme word is public.
        f.debug_struct("Bearer")
            .field("scheme", &self.scheme)
            .field("token", &self.token)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(s: &str) -> SecretString {
        SecretString::from(s.to_owned())
    }

    #[test]
    fn parses_bearer_and_strips_scheme() {
        let b = Bearer::from_authorization(&secret("Bearer abc123")).unwrap();
        assert_eq!(b.scheme(), "bearer");
        assert_eq!(b.token(), "abc123");
    }

    #[test]
    fn scheme_match_is_case_insensitive() {
        for variant in ["BEARER tok", "bearer tok", "BeArEr tok"] {
            let b = Bearer::from_authorization(&secret(variant)).unwrap();
            assert_eq!(b.scheme(), "bearer");
            assert_eq!(b.token(), "tok");
        }
    }

    #[test]
    fn tolerates_extra_whitespace() {
        let b = Bearer::from_authorization(&secret("Bearer   spaced token  ")).unwrap();
        // token is everything after the first whitespace run, trimmed
        assert_eq!(b.token(), "spaced token");
    }

    #[test]
    fn rejects_non_bearer_scheme() {
        assert_eq!(
            Bearer::from_authorization(&secret("Basic dXNlcjpwYXNz")).err(),
            Some(AuthError::UnsupportedScheme)
        );
    }

    #[test]
    fn rejects_malformed() {
        assert_eq!(
            Bearer::from_authorization(&secret("justonetoken")).err(),
            Some(AuthError::Malformed)
        );
        assert_eq!(
            Bearer::from_authorization(&secret("Bearer ")).err(),
            Some(AuthError::Malformed)
        );
    }

    #[test]
    fn debug_never_leaks_token() {
        let b = Bearer::from_authorization(&secret("Bearer topsecret-token")).unwrap();
        let dbg = format!("{b:?}");
        assert!(!dbg.contains("topsecret-token"), "{dbg}");
        assert!(dbg.contains("REDACTED"), "{dbg}");
        assert!(dbg.contains("bearer"), "{dbg}");
    }

    #[test]
    fn auth_error_display_carries_no_credential() {
        for e in [
            AuthError::Missing,
            AuthError::UnsupportedScheme,
            AuthError::Malformed,
        ] {
            assert!(!e.to_string().contains("abc123"));
        }
    }
}
