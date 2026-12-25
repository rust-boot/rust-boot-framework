#![forbid(unsafe_code)]

//! `rust-boot-test` — the partial-context test harness.
//!
//! Two tiers:
//!
//! - **Isolated config & mock substitution** — deterministic config isolation
//!   ([`isolated_config`], [`TestApp`]) plus [`mockall`] seams substituted with
//!   [`TestApp::replace`] / [`TestApp::replace_dyn`] (the `@MockBean` analogue:
//!   the supplied instance wins regardless of what the graph would otherwise
//!   have built).
//! - **Compile-time graph slicing (`web` feature)** — `TestApp::web_slice` and
//!   `TestApp::web_slice_to` prune the graph to *exactly* the components the
//!   selected controller subtree needs. Unreachable `#[component]`s are not
//!   constructed and their `Lifecycle::start` never runs, while a missing
//!   collaborator on a reachable controller still fails cleanly at build time.
//!
//! ```ignore
//! // @WebMvcTest(OrderController) in rust-boot form
//! let server = TestApp::new()
//!     .toml("[context.propagation]\nheaders = [\"x-tenant-id\"]")
//!     .replace_dyn::<dyn Repo + Send + Sync>(Arc::new(MockRepo::new()))
//!     .web_slice_to(&["OrderController"])?
//!     .serve()?;
//! let resp = server.get("/orders/7").send().await;
//! assert_eq!(resp.status_code(), 200);
//! ```
//!
//! The `web` feature pulls in `rust-boot-web` (`TestServer`, `TestRequest`,
//! `TestResponse`, and `web_slice*`); without it this crate provides the
//! config and graph harness only.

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
