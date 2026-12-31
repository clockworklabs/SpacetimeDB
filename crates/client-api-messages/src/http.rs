use std::collections::BTreeSet;
use std::iter;

use serde::{Deserialize, Serialize};
use spacetimedb_lib::metrics::ExecutionMetrics;
use spacetimedb_lib::{Hash, Identity, ProductType};

/// Set on a response from the `schema` endpoint to a request with `accessor_names=true`
/// when validating the returned schema again keeps every accessor name.
///
/// Servers that predate the `accessor_names` parameter ignore it and never set this header.
pub const SCHEMA_ACCESSOR_NAMES_HEADER: &str = "spacetime-schema-accessor-names";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqlStmtResult<Row> {
    pub schema: ProductType,
    pub rows: Vec<Row>,
    pub total_duration_micros: u64,
    #[serde(default)]
    pub stats: SqlStmtStats,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SqlStmtStats {
    pub rows_inserted: u64,
    pub rows_deleted: u64,
    pub rows_updated: u64,
}

impl SqlStmtStats {
    pub fn from_metrics(metrics: &ExecutionMetrics) -> Self {
        Self {
            rows_inserted: metrics.rows_inserted,
            rows_deleted: metrics.rows_deleted,
            rows_updated: metrics.rows_updated,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DatabaseTree {
    pub root: DatabaseTreeNode,
    pub children: Vec<DatabaseTree>,
}

impl DatabaseTree {
    pub fn iter(&self) -> impl Iterator<Item = &DatabaseTreeNode> + '_ {
        let mut stack = vec![self];
        iter::from_fn(move || {
            let node = stack.pop()?;
            for child in node.children.iter().rev() {
                stack.push(child);
            }
            Some(&node.root)
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DatabaseTreeNode {
    pub database_identity: Identity,
    pub database_names: BTreeSet<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DatabaseDeleteConfirmationResponse {
    pub database_tree: DatabaseTree,
    pub confirmation_token: Hash,
}
