//! `#[config]` binding: prefix extraction, relaxed binding, and injection into
//! regular components (LLD-02 §3.4).
//!
//! Conflict/duplicate cases live in `config_duplicate.rs` /
//! `config_component_clash.rs`: each integration test file is its own crate, and
//! therefore its own `linkme` distributed slice.

use rust_boot_core::{component, config, AppContext, Config};
use std::sync::Arc;

#[config(prefix = "db")]
#[derive(Debug, serde::Deserialize)]
#[serde(default)]
struct DbConfig {
    url: String,
    max_connections: u32,
}

impl Default for DbConfig {
    fn default() -> Self {
        Self {
            url: "memory://default".into(),
            max_connections: 1,
        }
    }
}

struct Repo {
    db: Arc<DbConfig>,
}

#[component]
impl Repo {
    pub fn new(db: Arc<DbConfig>) -> Self {
        Self { db }
    }
}

#[config(prefix = "cache", strict)]
#[derive(Debug, serde::Deserialize)]
#[serde(default)]
struct CacheConfig {
    max_items: u32,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self { max_items: 8 }
    }
}

fn isolated() -> rust_boot_core::ConfigBuilder {
    Config::builder().no_process_env().no_process_args()
}

fn context_with(toml: &str) -> AppContext {
    let config = isolated().toml_str(toml).build().expect("config builds");
    AppContext::builder()
        .config(config)
        .build()
        .expect("context builds")
}

#[test]
fn binds_config_and_injects_it_into_components() {
    let ctx = context_with(
        r#"
        [db]
        url = "postgres://localhost/app"
        max_connections = 9
        "#,
    );

    let db = ctx.get::<DbConfig>().expect("config singleton");
    assert_eq!(db.url, "postgres://localhost/app");
    assert_eq!(db.max_connections, 9);

    // regular components are constructed after config components and receive
    // the very same singleton (Arc identity, not a copy)
    let repo = ctx.get::<Repo>().expect("Repo");
    assert!(Arc::ptr_eq(&repo.db, &db));
}

#[test]
fn kebab_case_keys_bind_to_snake_case_fields() {
    // `#[config]` injects `#[serde(alias = "max-connections")]`
    let ctx = context_with("[db]\nmax-connections = 7");
    let db = ctx.get::<DbConfig>().expect("DbConfig");
    assert_eq!(db.max_connections, 7);
}

/// `strict` changes what is *tolerated*, not what *binds*: both spellings of a
/// modelled field still work in a strict section.
#[test]
fn strict_still_accepts_both_spellings() {
    let ctx = context_with("[cache]\nmax_items = 4");
    assert_eq!(ctx.get::<CacheConfig>().unwrap().max_items, 4);
    let ctx = context_with("[cache]\nmax-items = 5");
    assert_eq!(ctx.get::<CacheConfig>().unwrap().max_items, 5);
}

/// The headline property: a key the schema does not know (typo, camelCase, a
/// singular slip) is a startup error naming the offender and the accepted
/// fields — never a silently ignored value.
#[test]
fn strict_rejects_unknown_keys_loudly() {
    let err = AppContext::builder()
        .config(
            isolated()
                .toml_str("[cache]\nmax-items-typo = 4")
                .build()
                .unwrap(),
        )
        .build()
        .expect_err("strict section must refuse an unknown key");
    let msg = err.to_string();
    assert!(msg.contains("max-items-typo"), "names the key: {msg}");
    assert!(msg.contains("max_items"), "names the accepted field: {msg}");
    assert!(msg.contains("unknown field"), "serde's category: {msg}");
}

/// Without `strict`, unknown keys stay ignored (the deliberate opt-out for
/// sections that carry keys read via `Config::get`), and the raw tree still
/// holds the value.
#[test]
fn lenient_by_default_ignores_unmodelled_keys() {
    let ctx = context_with("[db]\nmax_connections = 2\npool-suffix = 9");
    assert_eq!(ctx.get::<DbConfig>().unwrap().max_connections, 2);
    assert_eq!(
        ctx.config().get::<u32>("db.pool-suffix").expect("raw read"),
        9
    );
}

#[test]
fn absent_prefix_falls_back_to_serde_defaults() {
    let ctx = context_with("");
    let db = ctx.get::<DbConfig>().expect("DbConfig");
    assert_eq!(db.url, "memory://default");
    assert_eq!(db.max_connections, 1);
}

#[test]
fn prefixes_are_independent() {
    let ctx = context_with(
        r#"
        [alpha]
        value = "a"
        [beta]
        value = "b"
        "#,
    );

    let alpha = ctx.get::<AlphaConfig>().expect("alpha");
    let beta = ctx.get::<BetaConfig>().expect("beta");
    assert_eq!(alpha.value, "a");
    assert_eq!(beta.value, "b");
}

#[config(prefix = "alpha")]
#[derive(Debug, serde::Deserialize)]
#[serde(default)]
struct AlphaConfig {
    value: String,
}

impl Default for AlphaConfig {
    fn default() -> Self {
        Self {
            value: "alpha-default".into(),
        }
    }
}

#[config(prefix = "beta")]
#[derive(Debug, serde::Deserialize)]
#[serde(default)]
struct BetaConfig {
    value: String,
}

impl Default for BetaConfig {
    fn default() -> Self {
        Self {
            value: "beta-default".into(),
        }
    }
}

#[test]
fn invalid_value_is_a_named_config_error() {
    let config = isolated()
        .toml_str("[db]\nmax_connections = \"not-a-number\"")
        .build()
        .expect("config merges (types are checked at bind time)");
    let err = AppContext::builder()
        .config(config)
        .build()
        .expect_err("invalid value must fail binding");
    let msg = err.to_string();
    assert!(msg.contains("DbConfig"), "unexpected error: {msg}");
    assert!(
        msg.contains("db.max_connections") || msg.contains("max_connections"),
        "error should name the offending key: {msg}"
    );
}
