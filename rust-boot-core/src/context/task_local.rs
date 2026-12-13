//! Task-local context scope and accessors (ADR-0009).
//!
//! The same primitive that carries [`RequestContext`] is the sanctioned
//! child-task propagation mechanism (`BootTask`, see [`crate::task`]). It
//! deliberately carries **context and observability metadata only** — never
//! transaction state (ADR-0009: transactions are borrowed connections; they
//! cannot be cloned, shared, or moved across tasks).

use std::future::Future;
use std::sync::Arc;

use super::request_context::RequestContext;

tokio::task_local! {
    /// The current task's request context. `Arc` is `'static` + `Send` + `Sync`
    /// + clonable, which is exactly why context (unlike transactions) is safe
    /// to propagate this way.
    static CURRENT_CONTEXT: Arc<RequestContext>;
}

/// The current task's [`RequestContext`], or `None` outside any
/// [`with_context`]/[`BootTask::spawn`] scope.
///
/// Uses `try_with` — never panics (ADR-0009).
///
/// [`BootTask::spawn`]: crate::task::BootTask::spawn
pub fn current_context() -> Option<Arc<RequestContext>> {
    CURRENT_CONTEXT.try_with(|ctx| ctx.clone()).ok()
}

/// Run `future` with `context` as the current task's [`RequestContext`]
/// (HLD-04 §3.2 — the ergonomic alternative to explicit passing).
pub async fn with_context<F>(context: Arc<RequestContext>, future: F) -> F::Output
where
    F: Future,
{
    CURRENT_CONTEXT.scope(context, future).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::RequestContext;
    use crate::task::BootTask;

    fn ctx(id: &str) -> Arc<RequestContext> {
        Arc::new(RequestContext::builder().correlation_id(id).build())
    }

    #[tokio::test]
    async fn none_outside_scope() {
        assert!(current_context().is_none());
    }

    #[tokio::test]
    async fn with_context_scopes_and_restores() {
        let context = ctx("abc");
        let id = context.id();
        with_context(context, async {
            let inner = current_context().expect("inside scope");
            assert_eq!(inner.correlation_id(), "abc");
            assert_eq!(inner.id(), id);
        })
        .await;
        assert!(current_context().is_none(), "scope must not leak");
    }

    /// The core ADR-0009 guarantee: `BootTask::spawn` carries the context into
    /// the child task; raw `tokio::spawn` does not.
    #[tokio::test]
    async fn boot_task_propagates_raw_spawn_does_not() {
        with_context(ctx("propagated"), async {
            let via_boot = BootTask::spawn(async {
                current_context().map(|c| c.correlation_id().to_string())
            })
            .await
            .expect("child task completes");
            assert_eq!(via_boot.as_deref(), Some("propagated"));

            let via_raw =
                tokio::spawn(async { current_context().map(|c| c.correlation_id().to_string()) })
                    .await
                    .expect("child task completes");
            assert!(
                via_raw.is_none(),
                "raw tokio::spawn must NOT see the context (ADR-0009)"
            );
        })
        .await;
    }

    /// Propagation must compose: a BootTask child of a BootTask child still
    /// sees the context.
    #[tokio::test]
    async fn boot_task_chains() {
        with_context(ctx("chained"), async {
            let outer = BootTask::spawn(async {
                BootTask::spawn(async { current_context().map(|c| c.correlation_id().to_string()) })
                    .await
                    .expect("inner task completes")
            })
            .await
            .expect("outer task completes");
            assert_eq!(outer.as_deref(), Some("chained"));
        })
        .await;
    }
}
