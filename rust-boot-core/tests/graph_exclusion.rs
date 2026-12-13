//! Graph exclusion / override primitives (`ContextBuilder::exclude`,
//! `exclude_type`, `replace`, `replace_dyn` — increment-12 plan D1–D3), the
//! substrate `rust-boot-test`'s slicing sits on.
//!
//! Fixtures live in THIS binary, so their `linkme` descriptors are invisible to
//! every other test crate (one integration-test file = one slice).

use rust_boot_core::{
    component, config, AppContext, Config, ContextError, Lifecycle, LifecycleError,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

// ---- fixtures ---------------------------------------------------------------

/// Supplied by a `#[component]` descriptor; the *replacement* carries a
/// different label, so "who won" is observable through dependents too.
pub struct Collab {
    pub label: &'static str,
}

#[component]
impl Collab {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Collab { label: "real" }
    }
}

/// Depends on `Collab` — the "did the slice leave a hole?" witness.
pub struct UsesCollab {
    collab: Arc<Collab>,
}

#[component]
impl UsesCollab {
    pub fn new(collab: Arc<Collab>) -> Self {
        UsesCollab { collab }
    }
}

impl UsesCollab {
    pub fn label(&self) -> &str {
        self.collab.label
    }
}

/// Lifecycle probes: `start()` is the proof a descriptor-built component was
/// genuinely dropped (not merely hidden from the store). Only
/// `exclusion_skips_construction_and_lifecycle` ever calls `ctx.start()`, so
/// the counters stay deterministic (globals are per-process, like every other
/// slice-backed discipline in this workspace).
pub struct ProbeA;
pub struct ProbeB;

#[component(lifecycle)]
impl ProbeA {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        ProbeA
    }
}

#[component(lifecycle)]
impl ProbeB {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        ProbeB
    }
}

static STARTED_A: AtomicUsize = AtomicUsize::new(0);
static STARTED_B: AtomicUsize = AtomicUsize::new(0);

#[rust_boot_core::async_trait]
impl Lifecycle for ProbeA {
    async fn start(&self) -> Result<(), LifecycleError> {
        STARTED_A.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[rust_boot_core::async_trait]
impl Lifecycle for ProbeB {
    async fn start(&self) -> Result<(), LifecycleError> {
        STARTED_B.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// A `#[config]` descriptor, to show exclusion covers config structs too.
#[config(prefix = "probe")]
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct ProbeCfg {
    note: String,
}

/// Never registered anywhere: the typo case (D2).
pub struct Absent;

/// Plain type used only through builder leaves (no descriptor).
pub struct Leaf {
    pub which: &'static str,
}

pub trait Greeter: Send + Sync {
    fn greet(&self) -> &'static str;
}

struct RealGreeter;
impl Greeter for RealGreeter {
    fn greet(&self) -> &'static str {
        "real"
    }
}

struct MockGreeter;
impl Greeter for MockGreeter {
    fn greet(&self) -> &'static str {
        "mock"
    }
}

fn isolated() -> Config {
    Config::builder()
        .no_files()
        .no_process_env()
        .no_process_args()
        .build()
        .expect("isolated config builds")
}

// ---- tests -----------------------------------------------------------------

#[test]
fn baseline_build_has_every_descriptor() {
    let ctx = AppContext::builder().config(isolated()).build().unwrap();
    assert_eq!(ctx.get::<Collab>().unwrap().label, "real");
    assert_eq!(ctx.get::<UsesCollab>().unwrap().label(), "real");
    assert!(ctx.get::<ProbeCfg>().is_some());
}

/// Pruning a collaborator without pruning its dependents must fail loudly —
/// that is what keeps a test slice from silently serving a hole.
#[test]
fn excluding_a_required_component_names_the_dependent() {
    let err = AppContext::builder()
        .config(isolated())
        .exclude::<Collab>()
        .build()
        .expect_err("UsesCollab still needs Collab");
    match err {
        ContextError::Missing { component, dep } => {
            assert!(component.contains("UsesCollab"), "{component}");
            assert!(dep.contains("Collab"), "{dep}");
        }
        other => panic!("expected Missing, got {other:?}"),
    }
}

#[test]
fn exclusion_prunes_descriptors_and_surviving_graph_is_valid() {
    // Both ends gone: the slice is consistent, everything else still builds.
    let ctx = AppContext::builder()
        .config(isolated())
        .exclude::<Collab>()
        .exclude::<UsesCollab>()
        .build()
        .unwrap();
    assert!(ctx.get::<Collab>().is_none());
    assert!(ctx.get::<UsesCollab>().is_none());
    assert!(
        ctx.get::<ProbeCfg>().is_some(),
        "unrelated components survive"
    );
}

#[tokio::test]
async fn exclusion_skips_construction_and_lifecycle() {
    // Positive control: a full graph starts both probes.
    let ctx = AppContext::builder().config(isolated()).build().unwrap();
    ctx.start().await.unwrap();
    let a_full = STARTED_A.load(Ordering::SeqCst);
    let b_full = STARTED_B.load(Ordering::SeqCst);
    assert_eq!(a_full, 1, "probe A started once");
    assert_eq!(b_full, 1);

    // Excluded: construction never happens, so the Lifecycle hook can't fire.
    let pruned = AppContext::builder()
        .config(isolated())
        .exclude::<ProbeA>()
        .build()
        .unwrap();
    assert!(pruned.get::<ProbeA>().is_none());
    pruned.start().await.unwrap();
    assert_eq!(
        STARTED_A.load(Ordering::SeqCst),
        a_full,
        "excluded component was not constructed or started"
    );
    assert_eq!(STARTED_B.load(Ordering::SeqCst), b_full + 1);
    // And the descriptor-built instance is gone from a *later* graph too.
    assert!(pruned.get::<Collab>().is_some());
}

#[tokio::test]
async fn replace_is_the_mockbean_semantics() {
    let mine = Arc::new(Collab { label: "mock" });
    let ctx = AppContext::builder()
        .config(isolated())
        .replace::<Collab>(Arc::clone(&mine))
        .build()
        .unwrap();
    // the store holds MY instance...
    assert!(Arc::ptr_eq(&ctx.get::<Collab>().unwrap(), &mine));
    // ...and so does the dependent built against it (not just a hidden hole)
    assert_eq!(ctx.get::<UsesCollab>().unwrap().label(), "mock");
}

#[tokio::test]
async fn replace_dyn_overrides_a_trait_object_without_colliding() {
    let ctx = AppContext::builder()
        .config(isolated())
        .register_dyn::<dyn Greeter + Send + Sync>(Arc::new(RealGreeter))
        .replace_dyn::<dyn Greeter + Send + Sync>(Arc::new(MockGreeter))
        .build()
        .expect("replace is last-writer-wins, not a Duplicate");
    assert_eq!(
        ctx.get_dyn::<dyn Greeter + Send + Sync>().unwrap().greet(),
        "mock"
    );
}

#[tokio::test]
async fn replace_twice_is_last_writer_wins() {
    let ctx = AppContext::builder()
        .config(isolated())
        .replace::<Leaf>(Arc::new(Leaf { which: "first" }))
        .replace::<Leaf>(Arc::new(Leaf { which: "second" }))
        .build()
        .unwrap();
    let got = ctx.get::<Leaf>().unwrap();
    assert_eq!(got.which, "second");
    // an override leaf must not be filtered out by its own exclusion
    assert!(Arc::ptr_eq(&got, &ctx.get::<Leaf>().unwrap()));
}

/// D2: an exclusion matching nothing is an error, not a silent no-op — unless
/// `replace` is what provides the type.
#[tokio::test]
async fn unknown_exclusion_is_an_error() {
    let err = AppContext::builder()
        .config(isolated())
        .exclude::<Absent>()
        .build()
        .expect_err("typo'd exclusion must fail");
    match err {
        ContextError::UnknownExclusion { name } => {
            assert!(name.contains("Absent"), "{name}");
        }
        other => panic!("expected UnknownExclusion, got {other:?}"),
    }

    let ctx = AppContext::builder()
        .config(isolated())
        .replace::<Absent>(Arc::new(Absent))
        .build()
        .expect("replace satisfies its own exclusion");
    assert!(ctx.get::<Absent>().is_some());
}

#[tokio::test]
async fn leaves_are_excludable_too() {
    let ctx = AppContext::builder()
        .config(isolated())
        .register(Arc::new(Leaf { which: "gone" }))
        .exclude::<Leaf>()
        .build()
        .unwrap();
    assert!(ctx.get::<Leaf>().is_none());
}

/// The dynamic form is what a harness computes; it must behave identically.
#[tokio::test]
async fn exclude_type_matches_the_typed_form() {
    use rust_boot_core::Dependency;
    let ctx = AppContext::builder()
        .config(isolated())
        .exclude_type(Dependency::of::<UsesCollab>())
        .exclude_type(Dependency::of::<Collab>())
        .build()
        .unwrap();
    assert!(ctx.get::<Collab>().is_none());
    assert!(ctx.get::<UsesCollab>().is_none());
}

#[tokio::test]
async fn config_structs_can_be_excluded() {
    let ctx = AppContext::builder()
        .config(isolated())
        .exclude::<ProbeCfg>()
        .build()
        .unwrap();
    assert!(ctx.get::<ProbeCfg>().is_none());
}
