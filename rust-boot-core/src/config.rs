//! Externalized configuration: figment-based merge with a fixed precedence
//! (HLD-02 §3, LLD-02 §3):
//!
//! **CLI args > OS env > profile files > base files > programmatic extras >
//! code defaults** (serde struct defaults, applied at deserialization).
//!
//! The ADR-0001 invariant: compile time chooses *which code* exists; this
//! module only supplies *values* to already-compiled code.
//!
//! Relaxed-binding subset (v0.1, LLD-02 §3.3): canonical keys are snake_case;
//! `#[config]` emits kebab-case serde aliases per field, and env vars nest via
//! a double underscore (`RUST_BOOT_DB__MAX_CONNECTIONS` → `db.max_connections`).
//! A full canonicalizing provider is deferred.

use std::any::{Any, TypeId};
use std::path::PathBuf;
use std::sync::Arc;

use figment::providers::{Format, Toml, Yaml};
use figment::value::{Dict, Map, Value};
use figment::{Figment, Metadata, Profile, Provider};
use linkme::distributed_slice;

/// Errors from loading or binding configuration.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// A figment load/extract failure (includes the offending key path).
    ///
    /// Boxed so `ConfigError` stays small: `figment::Error` is ~208 bytes and is
    /// returned across every config API, so an unboxed `Result` tripped
    /// `clippy::result_large_err` (Priority 0 / design-and-code-analysis §4.1).
    #[error("configuration error: {0}")]
    Figment(Box<figment::Error>),
}

impl From<figment::Error> for ConfigError {
    fn from(err: figment::Error) -> Self {
        ConfigError::Figment(Box::new(err))
    }
}

/// Metadata + factory for a `#[config]`-bound struct, registered as a
/// singleton component (`Arc<T>`) built from the merged config (LLD-02 §3.4).
pub struct ConfigComponentDescriptor {
    /// Fully-qualified type name (`module_path!()::Type`) for diagnostics.
    pub type_name: &'static str,
    /// Config prefix the struct is extracted from (`""` = root).
    pub prefix: &'static str,
    /// Function returning the concrete TypeId of this config struct.
    pub type_id: fn() -> TypeId,
    /// Binds the struct from the merged config. Runs before regular
    /// components, so config structs are available for constructor injection.
    pub make: fn(&Config) -> Result<Arc<dyn Any + Send + Sync>, ConfigError>,
}

/// Every registered `#[config]` struct (ADR-0007 distributed slice).
#[allow(unsafe_code)]
#[distributed_slice]
pub static CONFIG_COMPONENTS: [&'static ConfigComponentDescriptor];

/// All config descriptors, sorted by type name (deterministic construction).
pub fn config_component_descriptors() -> Vec<&'static ConfigComponentDescriptor> {
    let mut v: Vec<&'static ConfigComponentDescriptor> = CONFIG_COMPONENTS.to_vec();
    v.sort_by(|a, b| a.type_name.cmp(b.type_name));
    v
}

/// An immutable merged configuration snapshot. Clone is cheap (Figment is
/// internally shared); contexts hold one and expose it via
/// [`crate::AppContext::config`].
#[derive(Clone, Debug)]
pub struct Config {
    figment: Figment,
    /// Directory the file sources were loaded from (`.` by default).
    dir: PathBuf,
}

impl Config {
    /// Load with process defaults: `RUST_BOOT_` env prefix, process env/args,
    /// `application.{toml,yml}` from the working directory.
    pub fn load() -> Result<Self, ConfigError> {
        Self::builder().build()
    }

    /// A builder for explicit/testable configuration.
    pub fn builder() -> ConfigBuilder {
        ConfigBuilder::default()
    }

    /// Per-key typed getter (the `@Value`-style escape hatch, LLD-02 §3.4).
    pub fn get<'a, V: serde::Deserialize<'a>>(&self, key: &str) -> Result<V, ConfigError> {
        self.figment.extract_inner(key).map_err(ConfigError::from)
    }

    /// Extract the whole config into a typed struct.
    pub fn extract<T: serde::de::DeserializeOwned>(&self) -> Result<T, ConfigError> {
        self.figment.extract().map_err(ConfigError::from)
    }

    /// Extract `prefix`'s subtree into a typed struct (empty prefix = root).
    pub fn extract_prefix<T: serde::de::DeserializeOwned>(
        &self,
        prefix: &str,
    ) -> Result<T, ConfigError> {
        if prefix.is_empty() {
            self.extract()
        } else {
            self.figment
                .focus(prefix)
                .extract()
                .map_err(ConfigError::from)
        }
    }

    /// The underlying figment (for framework crates building providers).
    pub fn figment(&self) -> &Figment {
        &self.figment
    }

    /// Directory the file sources were loaded from (`.` by default).
    ///
    /// Relative *paths in config values* (for example TLS certificate paths)
    /// resolve against this, so a packaged app reads its files beside
    /// `application.yml` regardless of the process cwd; absolute paths are
    /// used as-is.
    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }
}

/// Fluent builder for [`Config`]. Process env/args are ON by default (the
/// `#[rust_boot_framework::main]` path); tests turn them off for determinism.
#[derive(Debug)]
pub struct ConfigBuilder {
    dir: PathBuf,
    env_prefix: String,
    use_files: bool,
    use_process_env: bool,
    use_process_args: bool,
    env_pairs: Vec<(String, String)>,
    args: Option<Vec<String>>,
    profile: Option<String>,
    extras: Vec<Figment>,
}

impl Default for ConfigBuilder {
    fn default() -> Self {
        Self {
            dir: PathBuf::from("."),
            env_prefix: "RUST_BOOT_".to_string(),
            use_files: true,
            use_process_env: true,
            use_process_args: true,
            env_pairs: Vec::new(),
            args: None,
            profile: None,
            extras: Vec::new(),
        }
    }
}

impl ConfigBuilder {
    /// Directory containing `application.{toml,yml}` (default: `.`).
    pub fn dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.dir = dir.into();
        self
    }

    /// Env var prefix (default: `RUST_BOOT_`). Nesting uses `__`:
    /// `RUST_BOOT_DB__MAX_CONNECTIONS=7` → `db.max_connections`.
    pub fn env_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.env_prefix = prefix.into();
        self
    }

    /// Ignore `application.{toml,yml}` (and `application-{profile}.*`) file
    /// sources entirely: nothing is read from `dir`.
    ///
    /// The point is *reproducible* configuration — a test that omits this is
    /// only accidentally isolated, because `dir` defaults to the current
    /// working directory and a stray `application.toml` would silently join
    /// the merge. Used by `rust-boot-test` (increment-12 plan D6).
    pub fn no_files(mut self) -> Self {
        self.use_files = false;
        self
    }

    /// Ignore process environment variables.
    pub fn no_process_env(mut self) -> Self {
        self.use_process_env = false;
        self
    }

    /// Ignore process CLI args.
    pub fn no_process_args(mut self) -> Self {
        self.use_process_args = false;
        self
    }

    /// Inject an env-style pair (must include the prefix; wins over process
    /// env). For tests and programmatic overrides.
    pub fn env_pair(mut self, key: &str, value: &str) -> Self {
        self.env_pairs.push((key.to_string(), value.to_string()));
        self
    }

    /// Append a CLI-style arg (`--key.path=value`). Using `arg`/`args`
    /// replaces process args.
    pub fn arg(mut self, arg: &str) -> Self {
        self.args.get_or_insert_with(Vec::new).push(arg.to_string());
        self
    }

    /// Replace the CLI args (highest-precedence source).
    pub fn args(mut self, args: Vec<String>) -> Self {
        self.args = Some(args);
        self
    }

    /// Active profile → loads `application-{profile}.{toml,yml}` over the base
    /// files. Defaults to `{PREFIX}PROFILE` from the environment.
    pub fn profile(mut self, profile: impl Into<String>) -> Self {
        self.profile = Some(profile.into());
        self
    }

    /// Merge a programmatic source (above files, below env/CLI).
    pub fn merge(mut self, figment: Figment) -> Self {
        self.extras.push(figment);
        self
    }

    /// Merge a TOML string (programmatic source).
    pub fn toml_str(mut self, toml: &str) -> Self {
        self.extras.push(Figment::new().merge(Toml::string(toml)));
        self
    }

    /// Merge a YAML string (programmatic source).
    pub fn yaml_str(mut self, yaml: &str) -> Self {
        self.extras.push(Figment::new().merge(Yaml::string(yaml)));
        self
    }

    /// Assemble the merged [`Config`].
    pub fn build(self) -> Result<Config, ConfigError> {
        // Lowest → highest precedence (later merges win).
        let mut fig = Figment::new();
        if self.use_files {
            fig = fig
                .merge(Toml::file(self.dir.join("application.toml")))
                .merge(Yaml::file(self.dir.join("application.yml")));
        }

        let profile = self.profile.clone().or_else(|| {
            if self.use_process_env {
                std::env::var(format!("{}PROFILE", self.env_prefix)).ok()
            } else {
                None
            }
        });
        if let Some(p) = &profile {
            if self.use_files {
                fig = fig
                    .merge(Toml::file(self.dir.join(format!("application-{p}.toml"))))
                    .merge(Yaml::file(self.dir.join(format!("application-{p}.yml"))));
            }
        }

        for extra in &self.extras {
            fig = fig.merge(extra.clone());
        }

        // Env: process vars (filtered by prefix) + injected pairs.
        let mut vars: Vec<(String, String)> = Vec::new();
        if self.use_process_env {
            vars.extend(std::env::vars().filter(|(k, _)| k.starts_with(&self.env_prefix)));
        }
        vars.extend(self.env_pairs);
        fig = fig.merge(VarSource {
            name: "environment",
            vars,
            prefix: self.env_prefix.clone(),
            sep: "__",
        });

        // CLI args: highest precedence.
        let cli: Vec<String> = match self.args {
            Some(a) => a,
            None if self.use_process_args => std::env::args().skip(1).collect(),
            None => Vec::new(),
        };
        fig = fig.merge(VarSource {
            name: "cli",
            vars: parse_cli_args(&cli),
            prefix: String::new(),
            sep: ".",
        });

        Ok(Config {
            figment: fig,
            dir: self.dir,
        })
    }
}

/// Parse `--key.path=value` tokens; anything else is ignored (test harness
/// flags, positional args, …).
fn parse_cli_args(args: &[String]) -> Vec<(String, String)> {
    args.iter()
        .filter_map(|a| {
            let a = a.strip_prefix("--")?;
            let (k, v) = a.split_once('=')?;
            if k.is_empty() {
                return None;
            }
            Some((k.to_string(), v.to_string()))
        })
        .collect()
}

/// A figment provider over `(key, value)` string pairs: strip `prefix`, split
/// on `sep` into a nested path, lowercase each segment. Values stay strings —
/// figment's typed-uncertainty coerces them at extraction (`"7"` → `u32`).
struct VarSource {
    name: &'static str,
    vars: Vec<(String, String)>,
    prefix: String,
    sep: &'static str,
}

impl Provider for VarSource {
    fn metadata(&self) -> Metadata {
        Metadata::named(self.name)
    }

    fn data(&self) -> Result<Map<Profile, Dict>, figment::Error> {
        let mut root = Dict::new();
        for (raw_key, value) in &self.vars {
            let Some(rest) = raw_key.strip_prefix(self.prefix.as_str()) else {
                continue;
            };
            let parts: Vec<String> = rest
                .split(self.sep)
                .map(|p| p.to_ascii_lowercase())
                .collect();
            if parts.is_empty() || parts.iter().any(|p| p.is_empty()) {
                continue;
            }
            insert_path(&mut root, &parts, parse_value(value));
        }
        let mut map = Map::new();
        map.insert(Profile::Default, root);
        Ok(map)
    }
}

/// Parse an env/CLI string into a typed figment [`Value`] — same semantics as
/// `figment::providers::Env`: `"7"` → number, `"true"` → bool, everything else
/// stays a string. Without this, a custom provider would hand figment
/// `Value::String("7")` and typed extraction into `u32` would fail.
fn parse_value(raw: &str) -> Value {
    raw.parse::<Value>()
        .expect("figment Value parsing is infallible")
}

/// Insert `value` at a nested path, creating intermediate dicts. A non-dict
/// collision (scalar where a subtree is needed) is replaced by the subtree —
/// deeper sources win.
fn insert_path(dict: &mut Dict, path: &[String], value: Value) {
    match path {
        [] => {}
        [leaf] => {
            dict.insert(leaf.clone(), value);
        }
        [head, rest @ ..] => {
            let entry = dict
                .entry(head.clone())
                .or_insert_with(|| Value::from(Dict::new()));
            match entry {
                Value::Dict(_, sub) => insert_path(sub, rest, value),
                other => {
                    let mut sub = Dict::new();
                    insert_path(&mut sub, rest, value);
                    *other = Value::from(sub);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, serde::Deserialize)]
    #[serde(default)]
    struct DbSettings {
        url: String,
        max_connections: u32,
    }

    impl Default for DbSettings {
        fn default() -> Self {
            Self {
                url: "memory://default".into(),
                max_connections: 1,
            }
        }
    }

    fn isolated() -> ConfigBuilder {
        Config::builder().no_process_env().no_process_args()
    }

    #[test]
    fn precedence_cli_beats_env_beats_file() {
        let cfg = isolated()
            .toml_str("[db]\nurl = \"from-file\"\nmax_connections = 5")
            .env_prefix("TESTCFG_")
            .env_pair("TESTCFG_DB__MAX_CONNECTIONS", "7")
            .arg("--db.url=from-cli")
            .build()
            .expect("build");

        // CLI wins for url; env beats file for max_connections ("7" → u32
        // via figment's typed uncertainty)
        assert_eq!(cfg.get::<String>("db.url").unwrap(), "from-cli");
        assert_eq!(cfg.get::<u32>("db.max_connections").unwrap(), 7);
    }

    #[test]
    fn env_nesting_and_lowercase() {
        let cfg = isolated()
            .env_prefix("NEST_")
            .env_pair("NEST_SERVER__BIND__PORT", "9090")
            .build()
            .unwrap();
        assert_eq!(cfg.get::<u16>("server.bind.port").unwrap(), 9090);
    }

    #[test]
    fn extract_prefix_with_struct_defaults() {
        // only max_connections provided; url comes from serde default
        let cfg = isolated()
            .toml_str("[db]\nmax_connections = 3")
            .build()
            .unwrap();
        let db = cfg.extract_prefix::<DbSettings>("db").unwrap();
        assert_eq!(db.max_connections, 3);
        assert_eq!(db.url, "memory://default");

        // absent prefix → all-default struct (#[serde(default)]), not an error
        let cfg = isolated().build().unwrap();
        let db = cfg.extract_prefix::<DbSettings>("nothing").unwrap();
        assert_eq!(db.max_connections, 1);
    }

    #[test]
    fn yaml_and_toml_extras_merge() {
        let cfg = isolated()
            .yaml_str("db:\n  url: yaml-url")
            .toml_str("[db]\nmax_connections = 9")
            .build()
            .unwrap();
        // both keys present; extras merge into one tree
        assert_eq!(cfg.get::<String>("db.url").unwrap(), "yaml-url");
        assert_eq!(cfg.get::<u32>("db.max_connections").unwrap(), 9);
    }

    #[test]
    fn cli_tokens_without_equals_are_ignored() {
        let cfg = isolated()
            .args(vec![
                "--exact".into(),
                "filter-pattern".into(),
                "--db.url=ok".into(),
            ])
            .build()
            .unwrap();
        assert_eq!(cfg.get::<String>("db.url").unwrap(), "ok");
        assert!(cfg.get::<String>("exact").is_err());
    }

    #[test]
    fn profile_files_override_base_files() {
        let dir = std::env::temp_dir().join(format!("rust-boot-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("application.toml"),
            "[db]\nurl = \"base\"\nmax_connections = 2",
        )
        .unwrap();
        std::fs::write(dir.join("application-dev.toml"), "[db]\nurl = \"dev\"").unwrap();

        let cfg = isolated().dir(&dir).profile("dev").build().unwrap();
        assert_eq!(cfg.get::<String>("db.url").unwrap(), "dev");
        // base value survives where the profile is silent
        assert_eq!(cfg.get::<u32>("db.max_connections").unwrap(), 2);

        let cfg = isolated().dir(&dir).build().unwrap();
        assert_eq!(cfg.get::<String>("db.url").unwrap(), "base");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_files_are_optional() {
        let cfg = isolated()
            .dir(std::env::temp_dir().join("definitely-not-a-rust-boot-dir"))
            .build();
        assert!(cfg.is_ok(), "absent config files must not fail the load");
    }
}
