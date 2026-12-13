//! Error types for the shared data boundary.

/// A migration failed inside a [`crate::Migrator`].
///
/// Carries the migrator's `name()` for diagnostics and boxes the backend
/// error opaquely — per ADR-0004/0010, native errors stay native *at the
/// transaction boundary*; migrations are framework-orchestrated, so their
/// failures get one shared, name-attributed type.
#[derive(Debug, thiserror::Error)]
#[error("migrator `{name}` failed: {source}")]
pub struct MigrationError {
    name: &'static str,
    source: Box<dyn std::error::Error + Send + Sync + 'static>,
}

impl MigrationError {
    /// Wrap a backend failure from the migrator named `name`.
    pub fn new(
        name: &'static str,
        source: impl Into<Box<dyn std::error::Error + Send + Sync + 'static>>,
    ) -> Self {
        Self {
            name,
            source: source.into(),
        }
    }

    /// The failing migrator's name.
    pub fn name(&self) -> &'static str {
        self.name
    }
}
