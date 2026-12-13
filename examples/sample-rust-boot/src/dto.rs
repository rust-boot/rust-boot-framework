//! Request/response DTOs.
//!
//! Mirrors the Spring `ItemRequest`/`ItemResponse` records: `name` is required
//! and non-blank (max 120), `description` is optional (max 512), `quantity` is
//! required and non-negative.

use validator::{Validate, ValidationError};

use crate::model::items;

#[derive(Debug, Clone, serde::Deserialize, Validate)]
pub struct ItemRequest {
    #[validate(custom(function = "validate_name"))]
    pub name: String,
    #[validate(length(max = 512))]
    pub description: Option<String>,
    #[validate(range(min = 0))]
    pub quantity: i32,
}

// `validator` passes `&String` for a `String` field, so the signature is
// dictated by the derive, not chosen here.
#[allow(clippy::ptr_arg)]
fn validate_name(name: &String) -> Result<(), ValidationError> {
    let name = name.as_str();
    if name.trim().is_empty() {
        return Err(ValidationError::new("must not be blank"));
    }
    if name.chars().count() > 120 {
        return Err(ValidationError::new("must be at most 120 characters"));
    }
    Ok(())
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemResponse {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub quantity: i32,
    pub created_at: String,
}

impl From<items::Model> for ItemResponse {
    fn from(item: items::Model) -> Self {
        Self {
            id: item.id,
            name: item.name,
            description: item.description,
            quantity: item.quantity,
            created_at: item.created_at,
        }
    }
}
