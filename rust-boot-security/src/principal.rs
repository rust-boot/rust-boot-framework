//! The authenticated principal and its validated role/authority strings
//! (ADR-0020).
//!
//! A [`Principal`] is what survives *authentication*: a stable subject plus the
//! grants the issuer asserted. It is not a credential — no token, no secret —
//! so it is `Clone` and safe to put in request extensions or log (`Debug`
//! includes the subject and roles, never a credential).
//!
//! Roles and authorities share one validated newtype ([`Role`]) so a typo or a
//! control character cannot become a grant. Spring's `ROLE_`/`SCOPE_` prefixes
//! are stripped at the boundary, once, so predicates compare bare names
//! (`acme-user`, `orders:read`) and never guess about prefixes.

use std::fmt;
use std::sync::Arc;

use serde_json::Value;
use thiserror::Error;

/// Spring's role prefix. Stripped by [`Role::parse`] when present.
pub const ROLE_PREFIX: &str = "ROLE_";
/// Spring's scope prefix. Stripped by [`Role::parse`] when present.
pub const SCOPE_PREFIX: &str = "SCOPE_";

/// Maximum accepted grant length, in characters. Long enough for real
/// `namespace:resource:action` authorities, short enough to bound memory and
/// log volume.
pub const MAX_GRANT_LEN: usize = 128;

/// A validated, prefix-normalized role or authority string.
///
/// The only constructor is [`Role::parse`], so every `Role` in a [`Principal`]
/// is non-empty, bounded, and free of whitespace/control characters. Parsing
/// strips a leading `ROLE_` or `SCOPE_` (case-insensitively) — otherwise the
/// value is preserved byte-for-byte; comparison is case-sensitive.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Role(String);

/// Why a string could not become a [`Role`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RoleError {
    /// Empty after trimming/normalization.
    #[error("grant is empty")]
    Empty,
    /// Longer than [`MAX_GRANT_LEN`] characters.
    #[error("grant exceeds {MAX_GRANT_LEN} characters")]
    TooLong,
    /// Contains whitespace or a control character.
    #[error("grant contains an invalid character {0:?}")]
    InvalidChar(char),
}

impl Role {
    /// Validate and normalize a role/authority string.
    ///
    /// # Normalization
    /// 1. trim surrounding whitespace;
    /// 2. strip one leading `ROLE_` **or** `SCOPE_` prefix, case-insensitively;
    /// 3. trim again, then validate (non-empty, ≤ [`MAX_GRANT_LEN`] chars, no
    ///    whitespace/control characters).
    pub fn parse(raw: &str) -> Result<Self, RoleError> {
        let trimmed = raw.trim();
        let normalized = strip_known_prefix(trimmed).trim();

        if normalized.is_empty() {
            return Err(RoleError::Empty);
        }
        if normalized.chars().count() > MAX_GRANT_LEN {
            return Err(RoleError::TooLong);
        }
        if let Some(c) = normalized
            .chars()
            .find(|c| c.is_whitespace() || c.is_control())
        {
            return Err(RoleError::InvalidChar(c));
        }
        Ok(Self(normalized.to_owned()))
    }

    /// The normalized grant, without a `ROLE_`/`SCOPE_` prefix.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn strip_known_prefix(s: &str) -> &str {
    for prefix in [ROLE_PREFIX, SCOPE_PREFIX] {
        if let Some(head) = s.get(..prefix.len()) {
            if head.eq_ignore_ascii_case(prefix) {
                return &s[prefix.len()..];
            }
        }
    }
    s
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl PartialEq<str> for Role {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for Role {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

/// An authenticated subject and the grants its issuer asserted.
///
/// Built by an [`Authenticator`](crate::Authenticator) and stored in request
/// extensions by the auth middleware. Handlers obtain it either as an axum
/// extractor (`Principal`) or from `request.extensions()`.
///
/// `roles` and `authorities` are deliberately separate: Spring's `hasRole`
/// reads authorities prefixed `ROLE_`, while `hasAuthority` reads scopes like
/// `orders:read`. Keeping the two lists apart makes the intent of a predicate
/// explicit instead of relying on prefix conventions.
///
/// `claims` is the optional verified claim map (JWT); a session or opaque-token
/// authenticator leaves it `None`, so the type stays protocol-agnostic. Claims
/// are verified facts, not the credential (the token never enters this type),
/// but they can carry PII: their `Debug` output is redacted per
/// [`ClaimLogPolicy`].
///
/// No `Eq`/`Hash`: `serde_json::Value` is only `PartialEq`, so `Principal`
/// (and `Claims`) derive `Clone, PartialEq` only.
#[derive(Debug, Clone, PartialEq)]
pub struct Principal {
    subject: String,
    roles: Vec<Role>,
    authorities: Vec<Role>,
    claims: Option<Claims>,
}

impl Principal {
    /// Construct a principal from already-validated grants (custom
    /// [`Authenticator`](crate::Authenticator) implementations, tests).
    /// Claims default to `None`; use [`Principal::with_claims`] to attach them.
    #[must_use]
    pub fn new(
        subject: impl Into<String>,
        roles: impl IntoIterator<Item = Role>,
        authorities: impl IntoIterator<Item = Role>,
    ) -> Self {
        Self {
            subject: subject.into(),
            roles: roles.into_iter().collect(),
            authorities: authorities.into_iter().collect(),
            claims: None,
        }
    }

    /// Attach verified claims (builder form).
    #[must_use]
    pub fn with_claims(mut self, claims: Claims) -> Self {
        self.claims = Some(claims);
        self
    }

    /// Attach verified claims, or leave the principal claim-less for `None`
    /// (the form a wrapper uses when it rebuilds a principal from another one).
    #[must_use]
    pub fn with_claims_opt(mut self, claims: Option<Claims>) -> Self {
        self.claims = claims;
        self
    }

    /// The issuer's stable identifier for this subject (`sub`).
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// Role grants (from the configured roles claim).
    #[must_use]
    pub fn roles(&self) -> &[Role] {
        &self.roles
    }

    /// Authority/scope grants (from the configured scope claim).
    #[must_use]
    pub fn authorities(&self) -> &[Role] {
        &self.authorities
    }

    /// The verified claims, when the credential carried them (JWT).
    #[must_use]
    pub fn claims(&self) -> Option<&Claims> {
        self.claims.as_ref()
    }

    /// Whether the principal holds `role`, after normalizing `role` the same
    /// way the token's claims were normalized (`ROLE_`/`SCOPE_` stripped,
    /// trimmed). Unparseable input is simply not a match.
    #[must_use]
    pub fn has_role(&self, role: &str) -> bool {
        Role::parse(role)
            .map(|r| self.roles.contains(&r))
            .unwrap_or(false)
    }

    /// Whether the principal holds any of `roles` (the `@PreAuthorize`
    /// `hasAnyRole(...)` equivalent). An empty list matches nothing.
    #[must_use]
    pub fn has_any_role(&self, roles: &[&str]) -> bool {
        roles.iter().any(|r| self.has_role(r))
    }

    /// Whether the principal holds the authority/scope `authority`.
    #[must_use]
    pub fn has_authority(&self, authority: &str) -> bool {
        Role::parse(authority)
            .map(|a| self.authorities.contains(&a))
            .unwrap_or(false)
    }

    /// Whether the principal holds any of `authorities`.
    #[must_use]
    pub fn has_any_authority(&self, authorities: &[&str]) -> bool {
        authorities.iter().any(|a| self.has_authority(a))
    }
}

/// Marker written in place of a claim value the log policy forbids.
pub const REDACTED_CLAIM_VALUE: &str = "<redacted>";

/// Which verified claim *values* may appear in logs.
///
/// The default allows nothing: a value is logged only when its claim name is in
/// `loggable` **and** not in `sensitive`. The deny-list wins, so widening the
/// allow-list can never accidentally leak a known-sensitive claim. Claim
/// *names* are always safe to show.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClaimLogPolicy {
    loggable: Vec<String>,
    sensitive: Vec<String>,
}

impl ClaimLogPolicy {
    /// Build a policy from an allow-list and a deny-list of claim names.
    #[must_use]
    pub fn new(
        loggable: impl IntoIterator<Item = impl Into<String>>,
        sensitive: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            loggable: loggable.into_iter().map(Into::into).collect(),
            sensitive: sensitive.into_iter().map(Into::into).collect(),
        }
    }

    /// Whether `claim`'s value may be logged: allow-listed and not sensitive.
    #[must_use]
    pub fn may_log(&self, claim: &str) -> bool {
        self.loggable.iter().any(|name| name == claim)
            && !self.sensitive.iter().any(|name| name == claim)
    }

    /// The allow-listed claim names.
    #[must_use]
    pub fn loggable(&self) -> &[String] {
        &self.loggable
    }

    /// The deny-listed claim names (always masked).
    #[must_use]
    pub fn sensitive(&self) -> &[String] {
        &self.sensitive
    }
}

/// Verified claims carried by a [`Principal`], with log-safe `Debug`.
///
/// Holds the verified claim map (never the raw token) and the
/// [`ClaimLogPolicy`] captured at authentication time. `Debug` prints every
/// claim *name* but masks values the policy does not allow, so tracing a
/// principal cannot leak PII by default.
///
/// Two `Claims` are equal when their claim maps are equal; the log policy is
/// configuration, not identity, and does not participate.
#[derive(Clone)]
pub struct Claims {
    map: serde_json::Map<String, Value>,
    log: Arc<ClaimLogPolicy>,
}

impl Claims {
    /// Wrap a verified claim map with the log policy to apply.
    #[must_use]
    pub fn new(map: serde_json::Map<String, Value>, log: Arc<ClaimLogPolicy>) -> Self {
        Self { map, log }
    }

    /// One claim value by name.
    #[must_use]
    pub fn get(&self, claim: &str) -> Option<&Value> {
        self.map.get(claim)
    }

    /// Whether the claim is present (even with a `null` value).
    #[must_use]
    pub fn contains(&self, claim: &str) -> bool {
        self.map.contains_key(claim)
    }

    /// Every claim, in map order.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Value)> {
        self.map.iter()
    }

    /// The underlying map (read-only).
    #[must_use]
    pub fn as_map(&self) -> &serde_json::Map<String, Value> {
        &self.map
    }

    /// The log policy applied to this map.
    #[must_use]
    pub fn log_policy(&self) -> &ClaimLogPolicy {
        &self.log
    }
}

impl fmt::Debug for Claims {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut entries = f.debug_map();
        for (claim, value) in &self.map {
            if self.log.may_log(claim) {
                entries.entry(claim, value);
            } else {
                entries.entry(claim, &REDACTED_CLAIM_VALUE);
            }
        }
        entries.finish()
    }
}

impl PartialEq for Claims {
    fn eq(&self, other: &Self) -> bool {
        self.map == other.map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_strips_role_and_scope_prefixes_case_insensitively() {
        for raw in ["ROLE_acme-user", "role_acme-user", "SCOPE_orders:read"] {
            let role = Role::parse(raw).unwrap();
            assert!(
                role.as_str() == "acme-user" || role.as_str() == "orders:read",
                "{role:?}"
            );
        }
    }

    #[test]
    fn parse_trims_and_preserves_case() {
        assert_eq!(Role::parse("  Acme-User  ").unwrap().as_str(), "Acme-User");
    }

    #[test]
    fn parse_rejects_empty_and_invalid() {
        assert_eq!(Role::parse("   "), Err(RoleError::Empty));
        assert_eq!(Role::parse("ROLE_"), Err(RoleError::Empty));
        assert!(matches!(
            Role::parse("two words"),
            Err(RoleError::InvalidChar(' '))
        ));
        assert!(matches!(
            Role::parse(&"x".repeat(MAX_GRANT_LEN + 1)),
            Err(RoleError::TooLong)
        ));
    }

    #[test]
    fn has_any_role_normalizes_query_side_too() {
        let p = Principal::new(
            "u1",
            [Role::parse("ROLE_acme-user").unwrap()],
            [Role::parse("SCOPE_orders:read").unwrap()],
        );
        assert!(p.has_role("acme-user"));
        assert!(p.has_role("ROLE_acme-user"));
        assert!(p.has_any_role(&["acme-admin", "acme-user"]));
        assert!(!p.has_any_role(&[]));
        assert!(!p.has_any_role(&["acme-admin"]));
    }

    #[test]
    fn roles_and_authorities_do_not_leak_into_each_other() {
        let p = Principal::new(
            "u1",
            [Role::parse("acme-user").unwrap()],
            [Role::parse("orders:read").unwrap()],
        );
        assert!(p.has_role("acme-user"));
        assert!(!p.has_role("orders:read"));
        assert!(p.has_authority("orders:read"));
        assert!(!p.has_authority("acme-user"));
        assert!(p.has_any_authority(&["orders:write", "SCOPE_orders:read"]));
    }

    fn claims_with(policy: ClaimLogPolicy) -> Claims {
        let mut map = serde_json::Map::new();
        map.insert("sub".into(), serde_json::json!("u1"));
        map.insert("email".into(), serde_json::json!("dev@example.com"));
        map.insert("tenant".into(), serde_json::json!("acme"));
        Claims::new(map, Arc::new(policy))
    }

    #[test]
    fn claims_debug_redacts_values_by_default() {
        let debug = format!("{:?}", claims_with(ClaimLogPolicy::default()));
        assert!(debug.contains("sub"), "{debug}");
        assert!(!debug.contains("u1"), "{debug}");
        assert!(!debug.contains("dev@example.com"), "{debug}");
        assert!(debug.contains(REDACTED_CLAIM_VALUE), "{debug}");
    }

    #[test]
    fn claim_log_policy_allow_lists_and_sensitive_wins() {
        let policy = ClaimLogPolicy::new(["tenant", "email"], ["email"]);
        assert!(policy.may_log("tenant"));
        assert!(!policy.may_log("email"));
        assert!(!policy.may_log("sub"));

        let debug = format!("{:?}", claims_with(policy));
        assert!(debug.contains("acme"), "{debug}");
        assert!(!debug.contains("dev@example.com"), "{debug}");
    }

    #[test]
    fn claims_equality_ignores_the_log_policy() {
        assert_eq!(
            claims_with(ClaimLogPolicy::default()),
            claims_with(ClaimLogPolicy::new(["sub"], [] as [&str; 0]))
        );
    }

    #[test]
    fn principal_claims_are_optional() {
        let bare = Principal::new("u1", [], []);
        assert!(bare.claims().is_none());

        let with = bare.with_claims(claims_with(ClaimLogPolicy::default()));
        assert_eq!(
            with.claims()
                .and_then(|claims| claims.get("tenant"))
                .and_then(Value::as_str),
            Some("acme")
        );
    }
}
