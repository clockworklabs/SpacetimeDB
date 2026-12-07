//! Everything that shapes a datastore run, in one place. Each run draws its
//! own schema and weights from these ranges; rule weights stay with the rules.

use crate::schema::SchemaProfile;

#[derive(Debug, Clone)]
pub struct DatastoreProfile {
    pub schema: SchemaProfile,
    /// Generated `Bytes` values are shorter than this.
    pub bytes_len_limit: u64,
    /// Each table draws an insert weight in `0..=table_weight_max`.
    /// A zero means the run never inserts into that table.
    pub table_weight_max: u64,
}

impl Default for DatastoreProfile {
    fn default() -> Self {
        Self {
            schema: SchemaProfile::default(),
            bytes_len_limit: 16,
            table_weight_max: 4,
        }
    }
}
