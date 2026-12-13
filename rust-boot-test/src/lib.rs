//! `rust-boot-test` — the partial-context harness (HLD-03 §6).
//!
//! Two tiers, both real:
//!
//! - **tier (a), zero magic** — deterministic config isolation
//!   ([`isolated_config`], [`TestApp`]) plus [`mockall`] seams substituted with
//!   [`TestApp::replace`] / [`TestApp::replace_dyn`] (the `@MockBean` analogue:
//!   the supplied instance wins regardless of what the graph would otherwise
//!   have built).
//! - **tier (b), the compile-time payoff** — `TestApp::web_slice` prunes the
//!   graph to *exactly* the components a controller subtree needs, using core's
//!   graph-exclusion primitive (increment-12 plan D1). A `#[component]` that
//!   nothing reachable injects is not constructed, so its `Lifecycle::start`
//!   never runs and a missing collaborator is a startup error rather than a
//!   mystery at the first request.
//!
//! ```ignore
//! // @WebMvcTest(OrderController) in rust-boot form
//! let app = TestApp::new()
//!     .toml("[context.propagation]\nheaders = [\"x-tenant-id\"]")
//!     .replace_dyn::<dyn Repo + Send + Sync>(Arc::new(MockRepo::new()))
//!     .web_slice_to(&["OrderController"])?
//!     .build()?;
//! let resp = TestServer::new(app)?.get("/orders/7").send().await;
//! assert_eq!(resp.status(), 200);
//! ```
//!
//! The `web` feature is what pulls in `rust-boot-web` (the slice seeds come
//! from the `CONTROLLERS` descriptor slice); without it this crate is the
//! config + graph harness only, so a data- or job-only app still gets tier (a).

mod app;
mod harness;
mod slice;
#[cfg(feature = "web")]
mod web;

pub use app::TestApp;
pub use harness::{isolated_config, test_config, HarnessError};
#[cfg(feature = "web")]
pub use web::{TestRequest, TestResponse, TestServer};

/// `mockall` is re-exported so a test module needs exactly one harness
/// dependency to write `MockRepo` (HLD-03 §6's `@MockBean` row).
pub use mockall;
/// Core is re-exported for the same reason: a test file that uses `TestApp`
/// should not have to name `rust-boot-core` separately.
pub use rust_boot_core;
