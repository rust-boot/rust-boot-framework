//! DI extractors (LLD-03 §2/§6; ADR-0011 + ADR-0019).
//!
//! axum 0.8 uses native `async fn` in extractor traits (no `async_trait`).
//! `Inject<T>` is a single-wrap `FromRequestParts` extractor reading `Arc<T>`
//! from request extensions (hydrated by the generated controller router).
//! Because it keys the extension lookup on `Arc<T>` — `TypeId::of::<Arc<T>>()`
//! — one impl serves both concrete and `dyn Trait + Send + Sync` targets, and
//! `?Sized` lets `T` be unsized (the ADR-0019 web seam).

use std::sync::Arc;

use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::request::Parts;
use axum::Json;
use serde::de::DeserializeOwned;
use validator::Validate;

use crate::error::{AppError, FieldError};

/// Injects a component `Arc<T>` hydrated into request extensions by the
/// `#[controller]` router. `T: ?Sized` so `Inject<dyn Trait + Send + Sync>`
/// works exactly like `Inject<Concrete>` (ADR-0019).
pub struct Inject<T: ?Sized>(pub Arc<T>);

impl<T: ?Sized> core::ops::Deref for Inject<T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T: ?Sized + core::fmt::Debug> core::fmt::Debug for Inject<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("Inject").field(&self.0).finish()
    }
}

impl<T, S> FromRequestParts<S> for Inject<T>
where
    T: ?Sized + Send + Sync + 'static,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<Arc<T>>()
            .cloned()
            .map(Inject)
            .ok_or_else(|| {
                // A thin runtime lookup; missing ⇒ startup-validation gap (ADR-0011).
                AppError::Internal(anyhow::anyhow!(
                    "no registered component for injection of {}",
                    std::any::type_name::<T>()
                ))
            })
    }
}

/// Body/query validated with the `validator` crate. Wraps an inner extractor
/// (typically `Json<T>`); deserialization + `Validate::validate` run at the
/// boundary, mapping failures to a typed 400 `ProblemDetail` (LLD-03 §6).
pub struct Validated<T>(pub T);

impl<T, S> FromRequest<S> for Validated<Json<T>>
where
    T: DeserializeOwned + Validate,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let Json(value) = Json::<T>::from_request(req, state)
            .await
            .map_err(|rejection| AppError::Validation {
                errors: vec![FieldError {
                    field: "body".into(),
                    message: rejection.body_text(),
                }],
            })?;
        value.validate().map_err(|errors| AppError::Validation {
            errors: to_field_errors(errors),
        })?;
        Ok(Validated(Json(value)))
    }
}

/// Flatten `validator`'s nested errors into a JSON-friendly list. Uses the
/// top-level `field_errors()` view (struct/list nesting is flattened by the
/// crate into dotted paths where applicable).
fn to_field_errors(errors: validator::ValidationErrors) -> Vec<FieldError> {
    errors
        .field_errors()
        .into_iter()
        .flat_map(|(field, errs)| {
            errs.iter().map(move |e| FieldError {
                field: field.to_string(),
                message: e
                    .message
                    .clone()
                    .map(|m| m.into_owned())
                    .unwrap_or_else(|| e.code.to_string()),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    #[derive(Debug)]
    struct Component {
        #[allow(dead_code)]
        value: u32,
    }

    #[tokio::test]
    async fn inject_reads_arc_from_extensions() {
        let (mut parts, _body) = Request::new(Body::empty()).into_parts();
        let shared = Arc::new(Component { value: 7 });
        parts.extensions.insert(Arc::clone(&shared));

        let Inject(got) =
            <Inject<Component> as FromRequestParts<()>>::from_request_parts(&mut parts, &())
                .await
                .expect("injected");
        assert!(Arc::ptr_eq(&got, &shared));
    }

    #[tokio::test]
    async fn inject_missing_is_500_internal() {
        let (mut parts, _body) = Request::new(Body::empty()).into_parts();
        let err = <Inject<Component> as FromRequestParts<()>>::from_request_parts(&mut parts, &())
            .await
            .expect_err("missing extension must reject");
        assert_eq!(err.status(), StatusCode::INTERNAL_SERVER_ERROR);
        // …and serializes as problem+json
        let resp = err.into_response();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    /// One `Inject<T>` impl covers the trait-object seam (ADR-0019).
    trait Marker: Send + Sync + core::fmt::Debug {
        fn id(&self) -> u32;
    }
    #[derive(Debug)]
    struct ImplA;
    impl Marker for ImplA {
        fn id(&self) -> u32 {
            1
        }
    }

    #[tokio::test]
    async fn inject_dyn_trait_object() {
        let (mut parts, _body) = Request::new(Body::empty()).into_parts();
        let obj: Arc<dyn Marker + Send + Sync> = Arc::new(ImplA);
        parts.extensions.insert(Arc::clone(&obj));

        let Inject(got) =
            <Inject<dyn Marker + Send + Sync> as FromRequestParts<()>>::from_request_parts(
                &mut parts,
                &(),
            )
            .await
            .expect("dyn injected");
        assert_eq!(got.id(), 1);
    }
}
