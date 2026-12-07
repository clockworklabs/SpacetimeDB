//! Everything that shapes a datastore run, in one place. Each run draws its
//! own schema, weights and storage from these ranges; rule weights stay with
//! the rules.

use crate::schema::SchemaProfile;

#[derive(Debug, Clone)]
pub struct DatastoreProfile {
    pub schema: SchemaProfile,
    /// Generated `Bytes` values are shorter than this in memory runs.
    pub bytes_len_limit: u64,
    /// Each table draws an insert weight in `0..=table_weight_max`.
    /// A zero means the run never inserts into that table.
    pub table_weight_max: u64,
    pub storage: StorageProfile,
}

/// Table storage. Ranges are inclusive and in pages.
#[derive(Debug, Clone)]
pub struct StorageProfile {
    /// Chance that a run uses tiny tiered budgets rather than unlimited memory.
    pub tiered_probability: f64,
    /// Memory budget. System tables never leave memory; the floor leaves them
    /// room. Each table that must stay in memory adds a page.
    pub resident_pages: (u64, u64),
    /// Local disk tier budget. Each table that must stay on disk adds a page.
    pub local_pages: (u64, u64),
    /// Generated `Bytes` values are shorter than this in tiered runs. Above
    /// the 992-byte blob threshold, so large values become blobs.
    pub bytes_len_limit: u64,
}

impl Default for DatastoreProfile {
    fn default() -> Self {
        Self {
            schema: SchemaProfile::default(),
            bytes_len_limit: 16,
            table_weight_max: 4,
            storage: StorageProfile {
                tiered_probability: 0.5,
                resident_pages: (32, 96),
                local_pages: (8, 64),
                bytes_len_limit: 4096,
            },
        }
    }
}
