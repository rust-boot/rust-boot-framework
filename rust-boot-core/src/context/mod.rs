//! Request context & propagation (ADR-0006) — three separated concerns:
//!
//! - **request context** ([`request_context`]) — immutable per-request data
//! - **propagation** ([`propagation`]) — carrier/propagator contracts + policy
//! - **task-local access & child-task propagation** ([`task_local`], ADR-0009)
//!
//! Observability (spans/logs) lives in `rust-boot-observability` and only
//! *reads* the identifiers carried here (ADR-0006 §5: integrate, don't
//! duplicate). Core stays protocol-independent (ADR-0016): no HTTP types here.

pub mod propagation;
pub mod request_context;
pub mod task_local;

pub use propagation::{
    AuthorizationPolicy, ContextCarrier, ContextConfig, ContextPropagator, CorrelationPolicy,
    CorrelationSource, DefaultPropagator, PropagationPolicy, TracingPolicy, AUTHORIZATION_HEADER,
    CORRELATION_HEADER, TRACEPARENT_HEADER,
};
pub use request_context::{
    generate_correlation_id, secret_string, ContextAttributes, ContextId, ContextMetadata,
    RequestContext, RequestContextBuilder, SecurityContext,
};
pub use task_local::{current_context, with_context};
