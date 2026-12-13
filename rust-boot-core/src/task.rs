//! `BootTask` — child-task propagation of context and tracing spans (ADR-0009).
//!
//! `tokio::task_local` values do **not** propagate into `tokio::spawn`ed tasks.
//! `BootTask::spawn` captures [`current_context()`] and the active
//! [`tracing::Span`] at spawn time and re-enters both in the child, which is
//! the only sanctioned way to carry request context across a spawn boundary.

use std::future::Future;
use std::sync::Arc;

use tokio::task::JoinHandle;
use tracing::Instrument;

use crate::context::{current_context, with_context, RequestContext};

/// Task spawning that preserves request context + tracing span (ADR-0009).
pub struct BootTask;

impl BootTask {
    /// Spawn `future` onto the tokio runtime, capturing the current
    /// [`RequestContext`] (if any) and the current tracing span; the child task
    /// re-enters both. Equivalent to `tokio::spawn` otherwise.
    pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let context = current_context();
        let parent_span = tracing::Span::current();
        tokio::spawn(Self::run_with_context(context, future).instrument(parent_span))
    }

    /// Wrap `future` so it re-enters the *currently captured* context and span
    /// when polled — for composition without spawning (`select!`, `join!`,
    /// `FuturesUnordered`, channel payloads).
    pub fn captured<F>(future: F) -> impl Future<Output = F::Output> + Send
    where
        F: Future + Send + 'static,
    {
        let context = current_context();
        let parent_span = tracing::Span::current();
        async move {
            match context {
                Some(ctx) => with_context(ctx, future).instrument(parent_span).await,
                None => future.instrument(parent_span).await,
            }
        }
    }

    async fn run_with_context<F>(context: Option<Arc<RequestContext>>, future: F) -> F::Output
    where
        F: Future,
    {
        match context {
            Some(ctx) => with_context(ctx, future).await,
            None => future.await,
        }
    }
}
