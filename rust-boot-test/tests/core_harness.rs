//! The core-only harness tier: config isolation, substitution, and manual
//! slicing (no `web` feature needed, so a data- or job-only crate can use it).

use std::sync::Arc;

use rust_boot_core::component;
use rust_boot_test::{isolated_config, test_config, TestApp};

// ---- fixtures ---------------------------------------------------------------

/// A collaborator with a constructor-supplied identity, so "descriptor-built"
/// and "harness-supplied" are distinguishable inside the SAME type.
pub struct Mailer {
    pub transport: &'static str,
}

#[component]
impl Mailer {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Mailer {
            transport: "production-smtp",
        }
    }
}

/// The trait boundary is where a real mock lives (`#[automock]` below): a
/// different Rust type can never occupy a concrete type's `TypeId` slot, so
/// `replace_dyn` is the `@MockBean` path and `replace` is the
/// "hand-fabricated instance of the real type" path.
/// `#[automock]` is the documented `@MockBean` recipe: the generated
/// `MockQueue` implements the trait, so it drops straight into
/// [`TestApp::replace_dyn`].
#[mockall::automock]
pub trait Queue: Send + Sync {
    fn depth(&self) -> u32;
}

struct QueueUser {
    queue: Arc<dyn Queue + Send + Sync>,
}

#[component]
impl QueueUser {
    #[allow(clippy::new_without_default)]
    pub fn new(queue: Arc<dyn Queue + Send + Sync>) -> Self {
        QueueUser { queue }
    }
}

/// A buildable component that NOTHING injects: the point of `slice_to([])` is
/// that it is gone, while `Mailer`/`QueueUser` survive their seeds. (The
/// "unbuildable component disappears from a slice" property lives in
/// `slice_pruning.rs`, because a descriptor nobody can build would fail *every*
/// build in a shared binary — linkme slices are per-binary, not per-test.)
pub struct Orphan;

#[component]
impl Orphan {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Orphan
    }
}

/// `unwrap_err` needs `Debug` on the success type (an `Arc<AppContext>` has
/// none), and adding a derive to a shared-graph type for a test's convenience
/// is the wrong trade.
fn failed<T>(
    r: Result<T, rust_boot_test::HarnessError>,
    why: &str,
) -> rust_boot_test::HarnessError {
    r.err()
        .unwrap_or_else(|| panic!("{why}: built successfully"))
}

// ---- tests ------------------------------------------------------------------

/// The isolation guarantee the hand-rolled helpers only approximated: an
/// ambient `RUST_BOOT_*` variable is invisible, and so is whatever
/// `application.toml` happens to sit in the directory `cargo test` ran from
/// (increment-12 plan D6).
#[test]
fn ambient_inputs_cannot_reach_a_harness_config() {
    #[derive(serde::Deserialize)]
    struct Probe {
        label: String,
    }

    std::env::set_var("RUST_BOOT_PROBE__LABEL", "from-the-developer-shell");
    let cfg = test_config()
        .toml_str("[probe]\nlabel = \"from-toml\"")
        .build()
        .unwrap();
    let via_env = cfg.extract_prefix::<Probe>("probe").unwrap().label;
    std::env::remove_var("RUST_BOOT_PROBE__LABEL");
    assert_eq!(via_env, "from-toml", "the env source is sealed off");

    // and a config that exists nowhere has nothing to leak in from
    assert!(
        isolated_config().extract_prefix::<Probe>("probe").is_err(),
        "nothing leaked in from files or env"
    );
}

#[test]
fn harness_precedence_is_toml_then_env_pair() {
    #[derive(serde::Deserialize)]
    struct AppCfg {
        name: String,
    }
    let cfg = test_config()
        .toml_str("[app]\nname = \"toml-name\"")
        .env_pair("RUST_BOOT_APP__NAME", "env-name")
        .build()
        .unwrap();
    assert_eq!(
        cfg.extract_prefix::<AppCfg>("app").unwrap().name,
        "env-name"
    );
}

/// `replace` skips the descriptor's constructor: the slot holds exactly the
/// instance the test supplied (same type, fabricated differently).
#[test]
fn replace_supplies_the_instance_instead_of_the_constructor() {
    let ctx = TestApp::new()
        .replace::<Mailer>(Arc::new(Mailer { transport: "stub" }))
        .register_dyn::<dyn Queue + Send + Sync>(Arc::new(QueueUserStub))
        .build()
        .unwrap();
    assert_eq!(ctx.get::<Mailer>().unwrap().transport, "stub");
}

/// `replace_dyn` + `mockall` is the `@MockBean` analogue at a trait boundary —
/// and the consumer sees the mock, not the real implementation.
#[test]
fn replace_dyn_is_the_mockbean_seam() {
    let mut mock = MockQueue::new();
    mock.expect_depth().returning(|| 7);

    let ctx = TestApp::new()
        .register_dyn::<dyn Queue + Send + Sync>(Arc::new(mock))
        .build()
        .unwrap();
    assert_eq!(
        ctx.get::<QueueUser>().unwrap().queue.depth(),
        7,
        "the component was constructed against the mock"
    );
}

#[test]
fn without_prunes_a_component() {
    let ctx = TestApp::new()
        .without::<Mailer>()
        .register_dyn::<dyn Queue + Send + Sync>(Arc::new(QueueUserStub))
        .build()
        .unwrap();
    assert!(ctx.get::<Mailer>().is_none());
    assert!(
        ctx.get::<QueueUser>().is_some(),
        "unrelated components survive"
    );
}

struct QueueUserStub;
impl Queue for QueueUserStub {
    fn depth(&self) -> u32 {
        0
    }
}

/// The payoff of tier (b) without any web dependency: seeding nothing keeps
/// nothing, seeding one component keeps its transitive closure, and the harness's
/// own registrations are never pruned.
#[test]
fn slicing_keeps_only_the_transitive_closure_of_the_seeds() {
    let empty = TestApp::new().slice_to([]).build().unwrap();
    assert!(empty.get::<Mailer>().is_none());
    assert!(empty.get::<QueueUser>().is_none());
    assert!(empty.get::<Orphan>().is_none());
    assert!(
        empty.get::<rust_boot_core::ContextConfig>().is_some(),
        "pruning a graph does not prune its configuration"
    );

    let ctx = TestApp::new()
        .slice_to([std::any::TypeId::of::<QueueUser>()])
        // QueueUser's own edge is a trait-object leaf: a slice keeps the seed,
        // the test still has to supply what the seed injects (that is the
        // "forgot a mock" error, not the harness's to fill in).
        .register_dyn::<dyn Queue + Send + Sync>(Arc::new(QueueUserStub))
        .register(Arc::new(42_u32))
        .build()
        .unwrap();
    assert!(ctx.get::<QueueUser>().is_some(), "the seed survives");
    assert!(ctx.get::<Mailer>().is_none(), "its sibling does not");
    assert!(ctx.get::<Orphan>().is_none());
    assert!(
        ctx.get::<u32>().is_some(),
        "explicit registrations are never pruned (the test asked for them)"
    );
}

/// A type declared but registered nowhere — the typo'd-slice case.
pub struct AbsentThing;

#[test]
fn excluding_something_absent_is_loud() {
    // plan D2 through the harness: a typo'd slice must fail, not pass vacuously
    let err = failed(
        TestApp::new().without::<AbsentThing>().build(),
        "a typo'd slice must be loud",
    );
    assert!(
        err.to_string().contains("AbsentThing"),
        "reported as an unknown exclusion: {err}"
    );
}
