//! Binary data stored by the broker and referenced by ID.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize)]
pub struct Blob {
    pub id: Uuid,
    pub size: usize,
}
