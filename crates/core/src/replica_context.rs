use spacetimedb_commitlog::SizeOnDisk;

use super::database_logger::DatabaseLogger;
use crate::config::ModuleHttpConfig;
use crate::db::relational_db::RelationalDB;
use crate::error::DBError;
use crate::messages::control_db::Database;
use crate::resource::ModuleInstanceMemoryTracker;
use crate::subscription::module_subscription_actor::ModuleSubscriptions;
use once_cell::sync::OnceCell;
use std::io;
use std::ops::Deref;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub type Result<T> = anyhow::Result<T>;

/// A "live" database.
#[derive(Clone)]
pub struct ReplicaContext {
    pub database: Database,
    pub replica_id: u64,
    pub logger: Arc<DatabaseLogger>,
    pub subscriptions: ModuleSubscriptions,
    pub module_instance_memory_tracker: ModuleInstanceMemoryTracker,
    pub module_http: ModuleHttpConfig,
    pub procedures_running: CancellationToken,
    /// The client for procedure HTTP requests, built on first use.
    /// Shared by all of this replica's module instances, so they reuse connections.
    pub module_http_client: OnceCell<reqwest::Client>,
}

impl ReplicaContext {
    /// The number of bytes on disk occupied by the database's durability layer.
    ///
    /// An in-memory database will return `Ok(0)`.
    pub fn durability_size_on_disk(&self) -> io::Result<SizeOnDisk> {
        self.relational_db().size_on_disk()
    }

    /// The size of the log file.
    pub fn log_file_size(&self) -> std::result::Result<u64, DBError> {
        Ok(self.logger.size()?)
    }

    /// Obtain an array which can be summed to obtain the total disk usage.
    ///
    /// Some sources of size-on-disk may error, in which case the corresponding array element will be None.
    pub fn total_disk_usage(&self) -> TotalDiskUsage {
        TotalDiskUsage {
            durability: self
                .durability_size_on_disk()
                .inspect_err(|e| {
                    log::warn!(
                        "database={} replica={}: failed to obtain durability size on disk: {:#}",
                        self.database.database_identity,
                        self.replica_id,
                        e
                    );
                })
                .ok(),
            logs: self
                .log_file_size()
                .inspect_err(|e| {
                    log::warn!(
                        "database={} replica={}: failed to obtain log file size: {:#}",
                        self.database.database_identity,
                        self.replica_id,
                        e
                    );
                })
                .ok(),
        }
    }

    /// The size in bytes of all of the in-memory data of the database.
    pub fn mem_usage(&self) -> usize {
        self.relational_db().size_in_memory()
    }

    /// Update data size stats.
    pub fn update_gauges(&self) {
        self.relational_db().update_data_size_metrics();
        self.subscriptions.update_gauges();
    }

    /// Returns a reference to the relational database.
    pub fn relational_db(&self) -> &Arc<RelationalDB> {
        self.subscriptions.relational_db()
    }
}

impl Deref for ReplicaContext {
    type Target = Database;

    fn deref(&self) -> &Self::Target {
        &self.database
    }
}

#[derive(Copy, Clone, Default)]
pub struct TotalDiskUsage {
    pub durability: Option<SizeOnDisk>,
    pub logs: Option<u64>,
}

impl TotalDiskUsage {
    /// Returns self, but if any of the sources are None then we take it from fallback
    pub fn or(self, fallback: TotalDiskUsage) -> Self {
        Self {
            durability: self.durability.or(fallback.durability),
            logs: self.logs.or(fallback.logs),
        }
    }
}
