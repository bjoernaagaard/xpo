// SPDX-License-Identifier: MIT
//! A `rusqlite` port of the `duroxide` 0.2.1 SQLite provider, schema-identical to it.
//!
//! The SQL text, the DDL and the `_sqlx_migrations` rows match `duroxide::providers::sqlite`
//! exactly, so stores that the sqlx provider wrote open here unchanged, and stores written here
//! open with the sqlx provider. Each provider call runs as one synchronous step on a blocking
//! thread, so a busy database never stalls the async runtime that drives the orchestrations.
#![expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cognitive_complexity,
    clippy::expect_used,
    clippy::fn_params_excessive_bools,
    clippy::format_push_string,
    clippy::manual_let_else,
    clippy::match_same_arms,
    clippy::match_wildcard_for_single_variants,
    clippy::needless_pass_by_value,
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the operations keep the SQL, casts and control flow of duroxide 0.2.1's SQLite provider verbatim, so stored values and error paths stay identical"
)]

use std::fmt;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use duroxide::providers::{
    DeleteInstanceResult, DispatcherCapabilityFilter, ExecutionInfo, InstanceFilter, InstanceInfo,
    InstanceTree, OrchestrationItem, Provider, ProviderAdmin, ProviderError, PruneOptions,
    PruneResult, QueueDepths, ScheduledActivityIdentifier, SessionFetchConfig, SystemMetrics,
    TagFilter, WorkItem,
};
use duroxide::{Event, EventKind};
use percent_encoding::percent_decode_str;
use rusqlite::types::{FromSql, FromSqlError, ToSql, Value, ValueRef};
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};
use sha2::{Digest, Sha384};
use tracing::debug;

/// Default limit for bulk operations when the caller gives none.
const DEFAULT_BULK_OPERATION_LIMIT: u32 = 1000;

/// The busy timeout of every connection, as in the sqlx provider.
const BUSY_TIMEOUT_MS: u32 = 60_000;

/// The `duroxide` migrations, byte-identical to the crate's, in version order.
const MIGRATIONS: [(i64, &str, &str); 13] = [
    (
        20_240_101_000_000,
        "initial schema",
        include_str!("rusqlite_provider/migrations/20240101000000_initial_schema.sql"),
    ),
    (
        20_240_102_000_000,
        "add attempt count",
        include_str!("rusqlite_provider/migrations/20240102000000_add_attempt_count.sql"),
    ),
    (
        20_240_103_000_000,
        "add worker visible at",
        include_str!("rusqlite_provider/migrations/20240103000000_add_worker_visible_at.sql"),
    ),
    (
        20_240_104_000_000,
        "add worker activity identity",
        include_str!(
            "rusqlite_provider/migrations/20240104000000_add_worker_activity_identity.sql"
        ),
    ),
    (
        20_240_105_000_000,
        "add parent instance id",
        include_str!("rusqlite_provider/migrations/20240105000000_add_parent_instance_id.sql"),
    ),
    (
        20_240_106_000_000,
        "add pinned version",
        include_str!("rusqlite_provider/migrations/20240106000000_add_pinned_version.sql"),
    ),
    (
        20_240_107_000_000,
        "add sessions",
        include_str!("rusqlite_provider/migrations/20240107000000_add_sessions.sql"),
    ),
    (
        20_240_108_000_000,
        "add custom status",
        include_str!("rusqlite_provider/migrations/20240108000000_add_custom_status.sql"),
    ),
    (
        20_240_109_000_000,
        "add activity tags",
        include_str!("rusqlite_provider/migrations/20240109000000_add_activity_tags.sql"),
    ),
    (
        20_240_110_000_000,
        "add kv store",
        include_str!("rusqlite_provider/migrations/20240110000000_add_kv_store.sql"),
    ),
    (
        20_240_111_000_000,
        "add kv last updated",
        include_str!("rusqlite_provider/migrations/20240111000000_add_kv_last_updated.sql"),
    ),
    (
        20_240_112_000_000,
        "add kv delta",
        include_str!("rusqlite_provider/migrations/20240112000000_add_kv_delta.sql"),
    ),
    (
        20_240_113_000_000,
        "add worker ready order",
        include_str!("rusqlite_provider/migrations/20240113000000_add_worker_ready_order.sql"),
    ),
];

/// The migration table exactly as sqlx 0.8 creates it, so `sqlite_master` keeps the same text.
const MIGRATIONS_TABLE: &str = "CREATE TABLE IF NOT EXISTS _sqlx_migrations (
    version BIGINT PRIMARY KEY,
    description TEXT NOT NULL,
    installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    success BOOLEAN NOT NULL,
    checksum BLOB NOT NULL,
    execution_time BIGINT NOT NULL
);";

/// A database failure, or data the provider could not read back.
#[derive(Debug)]
enum DbError {
    Sqlite(rusqlite::Error),
    Protocol(String),
}

impl fmt::Display for DbError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(formatter, "{error}"),
            Self::Protocol(message) => {
                write!(
                    formatter,
                    "encountered unexpected or invalid data: {message}"
                )
            }
        }
    }
}

impl std::error::Error for DbError {}

impl From<rusqlite::Error> for DbError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl DbError {
    fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Sqlite(rusqlite::Error::SqliteFailure(failure, _))
                if matches!(
                    failure.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                )
        )
    }
}

/// The result of a statement run for its effect.
#[derive(Debug, Clone, Copy)]
struct Done {
    changes: u64,
}

impl Done {
    fn rows_affected(self) -> u64 {
        self.changes
    }
}

/// One fetched row, owned, read by column name or position.
#[derive(Debug)]
struct Row {
    columns: Arc<[String]>,
    values: Vec<Value>,
}

/// A column of a [`Row`], by name or by position.
trait RowIndex {
    fn position(&self, row: &Row) -> Result<usize, DbError>;
}

impl RowIndex for &str {
    fn position(&self, row: &Row) -> Result<usize, DbError> {
        row.columns
            .iter()
            .position(|name| name == self)
            .ok_or_else(|| DbError::Sqlite(rusqlite::Error::InvalidColumnName((*self).to_owned())))
    }
}

impl RowIndex for usize {
    fn position(&self, row: &Row) -> Result<usize, DbError> {
        if *self < row.values.len() {
            Ok(*self)
        } else {
            Err(DbError::Sqlite(rusqlite::Error::InvalidColumnIndex(*self)))
        }
    }
}

impl Row {
    /// Decodes SQL NULL the way sqlx 0.8 does: `Option` reads `None`, and any other type reads
    /// the zero value `sqlite3_value_*` returns for NULL (`""`, `0`, `0.0` or an empty blob).
    fn sqlx_null<T>(decode: impl Fn(ValueRef<'_>) -> Result<T, FromSqlError>) -> Option<T> {
        [
            ValueRef::Null,
            ValueRef::Text(b""),
            ValueRef::Integer(0),
            ValueRef::Real(0.0),
            ValueRef::Blob(b""),
        ]
        .into_iter()
        .find_map(|candidate| decode(candidate).ok())
    }

    fn try_get<T: FromSql, I: RowIndex>(&self, index: I) -> Result<T, DbError> {
        let position = index.position(self)?;
        let value = ValueRef::from(&self.values[position]);
        if value == ValueRef::Null
            && let Some(decoded) = Self::sqlx_null(T::column_result)
        {
            return Ok(decoded);
        }
        T::column_result(value).map_err(|error| {
            let name = self.columns[position].clone();
            DbError::Sqlite(match error {
                FromSqlError::InvalidType => {
                    rusqlite::Error::InvalidColumnType(position, name, value.data_type())
                }
                other => rusqlite::Error::FromSqlConversionFailure(
                    position,
                    value.data_type(),
                    Box::new(other),
                ),
            })
        })
    }
}

/// A statement with the values it binds, run against one connection.
struct Query<'a> {
    sql: String,
    values: Vec<Box<dyn ToSql + 'a>>,
}

impl fmt::Debug for Query<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Query")
            .field("sql", &self.sql)
            .field("values", &self.values.len())
            .finish()
    }
}

fn query<'a>(sql: &str) -> Query<'a> {
    Query {
        sql: sql.to_owned(),
        values: Vec::new(),
    }
}

impl<'a> Query<'a> {
    fn bind<V: ToSql + 'a>(mut self, value: V) -> Self {
        self.values.push(Box::new(value));
        self
    }

    fn prepared<'conn>(
        &self,
        conn: &'conn Connection,
    ) -> Result<rusqlite::CachedStatement<'conn>, DbError> {
        let mut statement = conn.prepare_cached(&self.sql)?;
        for (offset, value) in self.values.iter().enumerate() {
            statement.raw_bind_parameter(offset + 1, &**value)?;
        }
        Ok(statement)
    }

    fn execute(self, conn: &Connection) -> Result<Done, DbError> {
        let mut statement = self.prepared(conn)?;
        let mut rows = statement.raw_query();
        while rows.next()?.is_some() {}
        Ok(Done {
            changes: conn.changes(),
        })
    }

    fn fetch_all(self, conn: &Connection) -> Result<Vec<Row>, DbError> {
        let mut statement = self.prepared(conn)?;
        let columns: Arc<[String]> = statement.column_names().map(str::to_owned).collect();
        let width = columns.len();
        let mut rows = statement.raw_query();
        let mut fetched = Vec::new();
        while let Some(row) = rows.next()? {
            let values = (0..width)
                .map(|index| {
                    let value = row.get_ref(index)?;
                    Value::try_from(value).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            index,
                            value.data_type(),
                            Box::new(error),
                        )
                    })
                })
                .collect::<Result<Vec<_>, rusqlite::Error>>()?;
            fetched.push(Row {
                columns: Arc::clone(&columns),
                values,
            });
        }
        Ok(fetched)
    }

    fn fetch_optional(self, conn: &Connection) -> Result<Option<Row>, DbError> {
        Ok(self.fetch_all(conn)?.into_iter().next())
    }

    fn fetch_one(self, conn: &Connection) -> Result<Row, DbError> {
        self.fetch_optional(conn)?
            .ok_or(DbError::Sqlite(rusqlite::Error::QueryReturnedNoRows))
    }
}

/// A query whose rows decode into `T`, a tuple of columns.
#[derive(Debug)]
struct QueryAs<'a, T> {
    query: Query<'a>,
    row: PhantomData<T>,
}

/// A tuple read from the leading columns of a [`Row`].
trait FromRow: Sized {
    fn from_row(row: &Row) -> Result<Self, DbError>;
}

impl<A: FromSql> FromRow for (A,) {
    fn from_row(row: &Row) -> Result<Self, DbError> {
        Ok((row.try_get(0)?,))
    }
}

impl<A: FromSql, B: FromSql> FromRow for (A, B) {
    fn from_row(row: &Row) -> Result<Self, DbError> {
        Ok((row.try_get(0)?, row.try_get(1)?))
    }
}

fn query_as<'a, T: FromRow>(sql: &str) -> QueryAs<'a, T> {
    QueryAs {
        query: query(sql),
        row: PhantomData,
    }
}

impl<'a, T: FromRow> QueryAs<'a, T> {
    fn bind<V: ToSql + 'a>(mut self, value: V) -> Self {
        self.query = self.query.bind(value);
        self
    }

    fn fetch_all(self, conn: &Connection) -> Result<Vec<T>, DbError> {
        self.query
            .fetch_all(conn)?
            .iter()
            .map(T::from_row)
            .collect()
    }

    fn fetch_optional(self, conn: &Connection) -> Result<Option<T>, DbError> {
        self.query
            .fetch_optional(conn)?
            .as_ref()
            .map(T::from_row)
            .transpose()
    }
}

/// A query whose rows decode into the single value `T` of their first column.
#[derive(Debug)]
struct QueryScalar<'a, T> {
    query: Query<'a>,
    value: PhantomData<T>,
}

fn query_scalar<'a, T: FromSql>(sql: &str) -> QueryScalar<'a, T> {
    QueryScalar {
        query: query(sql),
        value: PhantomData,
    }
}

impl<'a, T: FromSql> QueryScalar<'a, T> {
    fn bind<V: ToSql + 'a>(mut self, value: V) -> Self {
        self.query = self.query.bind(value);
        self
    }

    fn fetch_optional(self, conn: &Connection) -> Result<Option<T>, DbError> {
        self.query
            .fetch_optional(conn)?
            .map(|row| row.try_get(0))
            .transpose()
    }

    fn fetch_one(self, conn: &Connection) -> Result<T, DbError> {
        self.query.fetch_one(conn)?.try_get(0)
    }
}

/// Where a store lives and how it opens, parsed from a `sqlite:` URL.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Location {
    Memory,
    File { path: String, flags: OpenFlags },
}

impl Location {
    /// Parses a `sqlite:` URL the way sqlx 0.8 does: the path is percent-decoded, and an
    /// unknown parameter or value is an error rather than a silent default.
    fn parse(database_url: &str) -> Result<Self, DbError> {
        if database_url.contains(":memory:") || database_url.contains("mode=memory") {
            return Ok(Self::Memory);
        }
        let rest = database_url
            .trim_start_matches("sqlite://")
            .trim_start_matches("sqlite:");
        let (path, parameters) = rest.split_once('?').unwrap_or((rest, ""));
        let path = percent_decode_str(path)
            .decode_utf8()
            .map_err(|error| DbError::Protocol(format!("the store path is not UTF-8: {error}")))?
            .into_owned();
        let mut access = OpenFlags::SQLITE_OPEN_READ_WRITE;
        for pair in parameters.split('&').filter(|pair| !pair.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            match (key, value) {
                ("mode", "ro") => access = OpenFlags::SQLITE_OPEN_READ_ONLY,
                ("mode", "rw") => access = OpenFlags::SQLITE_OPEN_READ_WRITE,
                ("mode", "rwc") => {
                    access = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
                }
                ("cache", "private" | "shared") => {}
                ("mode" | "cache", _) => {
                    return Err(DbError::Protocol(format!(
                        "unknown value {value:?} for `{key}`"
                    )));
                }
                _ => {
                    return Err(DbError::Protocol(format!(
                        "unknown query parameter `{key}` while parsing connection URL"
                    )));
                }
            }
        }
        Ok(Self::File {
            path,
            flags: access | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        })
    }

    fn open(&self) -> Result<Connection, DbError> {
        let conn = match self {
            Self::Memory => {
                let conn = Connection::open_in_memory()?;
                query("PRAGMA journal_mode = MEMORY").execute(&conn)?;
                query("PRAGMA synchronous = OFF").execute(&conn)?;
                conn
            }
            Self::File { path, flags } => {
                let conn = Connection::open_with_flags(path, *flags)?;
                query("PRAGMA journal_mode = WAL").execute(&conn)?;
                query("PRAGMA synchronous = WAL").execute(&conn)?;
                query("PRAGMA wal_autocheckpoint = 10000").execute(&conn)?;
                query("PRAGMA cache_size = -64000").execute(&conn)?;
                conn
            }
        };
        conn.set_prepared_statement_cache_capacity(256);
        query(&format!("PRAGMA busy_timeout = {BUSY_TIMEOUT_MS}")).execute(&conn)?;
        query("PRAGMA foreign_keys = ON").execute(&conn)?;
        Ok(conn)
    }
}

/// Applies the `duroxide` migrations the way `sqlx::migrate!` does, with the same rows.
fn run_migrations(conn: &mut Connection) -> Result<(), DbError> {
    query(MIGRATIONS_TABLE).execute(conn)?;
    let dirty: Option<i64> = query_scalar(
        "SELECT version FROM _sqlx_migrations WHERE success = false ORDER BY version LIMIT 1",
    )
    .fetch_optional(conn)?;
    if let Some(version) = dirty {
        return Err(DbError::Protocol(format!(
            "migration {version} is partially applied"
        )));
    }
    let applied: Vec<(i64, Vec<u8>)> =
        query_as("SELECT version, checksum FROM _sqlx_migrations ORDER BY version")
            .fetch_all(conn)?;
    for (version, checksum) in &applied {
        let Some((_, _, sql)) = MIGRATIONS.iter().find(|(known, _, _)| known == version) else {
            return Err(DbError::Protocol(format!(
                "migration {version} was applied but is missing"
            )));
        };
        if Sha384::digest(sql.as_bytes()).as_slice() != checksum.as_slice() {
            return Err(DbError::Protocol(format!(
                "migration {version} was applied but has been modified"
            )));
        }
    }
    for (version, description, sql) in MIGRATIONS {
        if applied.iter().any(|(known, _)| *known == version) {
            continue;
        }
        let started = Instant::now();
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        query(
            "INSERT INTO _sqlx_migrations ( version, description, success, checksum, execution_time ) VALUES ( ?1, ?2, TRUE, ?3, -1 )",
        )
        .bind(version)
        .bind(description)
        .bind(Sha384::digest(sql.as_bytes()).to_vec())
        .execute(&tx)?;
        tx.commit()?;
        let elapsed = i64::try_from(started.elapsed().as_nanos()).unwrap_or(i64::MAX);
        query("UPDATE _sqlx_migrations SET execution_time = ?1 WHERE version = ?2")
            .bind(elapsed)
            .bind(version)
            .execute(conn)?;
    }
    Ok(())
}

/// Opens a store and brings its schema up to date, falling back to direct schema creation when
/// the migrations cannot run, as the sqlx provider does.
fn open_store(location: &Location) -> Result<Connection, DbError> {
    let mut conn = location.open()?;
    match location {
        Location::Memory => SqliteOps::create_schema(&conn)?,
        Location::File { .. } => {
            if let Err(error) = run_migrations(&mut conn) {
                debug!("Migration failed: {}, falling back to create_schema", error);
                SqliteOps::create_schema(&conn)?;
            }
        }
    }
    Ok(conn)
}

/// A `duroxide` provider over one SQLite connection, schema-compatible with
/// `duroxide::providers::sqlite::SqliteProvider`.
#[derive(Clone)]
pub struct RusqliteProvider {
    conn: Arc<Mutex<Connection>>,
}

impl fmt::Debug for RusqliteProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RusqliteProvider")
            .finish_non_exhaustive()
    }
}

impl RusqliteProvider {
    /// Opens the store at a `sqlite:<path>?mode=rw|rwc` URL, or a private in-memory store for
    /// `sqlite::memory:`, and applies any migration it lacks.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be opened or its schema cannot be created.
    /// Opens or creates a SQLite database at `database_url` and applies the 13 `duroxide` 0.2.1 migrations.
    ///
    /// # Errors
    ///
    /// Returns an error if the SQLite URL cannot be parsed, the file cannot be opened,
    /// or schema migration fails.
    pub async fn new(database_url: &str) -> anyhow::Result<Self> {
        let location = Location::parse(database_url)?;
        let conn = tokio::task::spawn_blocking(move || open_store(&location)).await??;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    async fn blocking<T, F>(&self, operation: &'static str, work: F) -> Result<T, ProviderError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, ProviderError> + Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let mut guard = conn.lock().map_err(|_| {
                ProviderError::permanent(operation, "the SQLite connection lock is poisoned")
            })?;
            work(&mut guard)
        })
        .await
        .map_err(|error| {
            ProviderError::permanent(operation, format!("the SQLite task failed: {error}"))
        })?
    }
}

/// The provider operations as synchronous steps on one connection.
#[derive(Debug)]
struct SqliteOps;

impl SqliteOps {
    fn get_instance_tree(
        conn: &mut Connection,
        instance_id: &str,
    ) -> Result<InstanceTree, ProviderError> {
        let mut all_ids = vec![];
        let mut to_process = vec![instance_id.to_string()];
        while let Some(parent_id) = to_process.pop() {
            all_ids.push(parent_id.clone());
            let children = Self::list_children(conn, &parent_id)?;
            to_process.extend(children);
        }
        Ok(InstanceTree {
            root_id: instance_id.to_string(),
            all_ids,
        })
    }

    fn begin_write_transaction<'conn>(
        conn: &'conn mut Connection,
        operation: &str,
    ) -> Result<Transaction<'conn>, ProviderError> {
        conn.transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| Self::db_error(operation, e))
    }

    fn db_error(operation: &str, e: impl Into<DbError>) -> ProviderError {
        let e = e.into();
        let error_msg = e.to_string();
        if e.is_busy()
            || error_msg.contains("database is locked")
            || error_msg.contains("SQLITE_BUSY")
        {
            return ProviderError::retryable(operation, format!("Database locked: {error_msg}"));
        }
        if error_msg.contains("UNIQUE constraint") || error_msg.contains("PRIMARY KEY") {
            return ProviderError::permanent(
                operation,
                format!("Constraint violation: {error_msg}"),
            );
        }
        if error_msg.contains("connection") || error_msg.contains("timeout") {
            return ProviderError::retryable(operation, format!("Connection error: {error_msg}"));
        }
        ProviderError::retryable(operation, error_msg)
    }

    /// Internal method to enqueue orchestrator work with optional visibility delay
    fn enqueue_orchestrator_work_with_delay(
        conn: &mut Connection,
        item: WorkItem,
        delay: Option<Duration>,
    ) -> Result<(), ProviderError> {
        let work_item = serde_json::to_string(&item).map_err(|e| {
            ProviderError::permanent(
                "enqueue_for_orchestrator",
                format!("Serialization error: {e}"),
            )
        })?;
        let instance = match &item {
            WorkItem::StartOrchestration { instance, .. }
            | WorkItem::ActivityCompleted { instance, .. }
            | WorkItem::ActivityFailed { instance, .. }
            | WorkItem::TimerFired { instance, .. }
            | WorkItem::ExternalRaised { instance, .. }
            | WorkItem::QueueMessage { instance, .. }
            | WorkItem::CancelInstance { instance, .. }
            | WorkItem::ContinueAsNew { instance, .. } => instance,
            WorkItem::SubOrchCompleted {
                parent_instance, ..
            }
            | WorkItem::SubOrchFailed {
                parent_instance, ..
            } => parent_instance,
            _ => {
                return Err(ProviderError::permanent(
                    "enqueue_for_orchestrator",
                    "Invalid work item type",
                ));
            }
        };
        tracing::debug!(
            target: "duroxide::providers::sqlite",
            ?item,
            instance = %instance,
            delay = ?delay,
            "enqueue_orchestrator_work_with_delay"
        );

        let visible_at = if let Some(delay) = delay {
            Self::timestamp_after(delay)
        } else {
            Self::now_millis()
        };

        query(
            "INSERT INTO orchestrator_queue (instance_id, work_item, visible_at) VALUES (?, ?, ?)",
        )
        .bind(instance)
        .bind(work_item)
        .bind(visible_at)
        .execute(&*conn)
        .map_err(|e| Self::db_error("enqueue_for_orchestrator", e))?;

        Ok(())
    }

    /// Create schema directly (for in-memory databases)
    fn create_schema(pool: &Connection) -> Result<(), DbError> {
        query(
            r"
            CREATE TABLE IF NOT EXISTS instances (
                instance_id TEXT PRIMARY KEY,
                orchestration_name TEXT NOT NULL,
                orchestration_version TEXT,
                current_execution_id INTEGER NOT NULL DEFAULT 1,
                custom_status TEXT,
                custom_status_version INTEGER NOT NULL DEFAULT 0,
                created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
                updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
                parent_instance_id TEXT REFERENCES instances(instance_id)
            )
            ",
        )
        .execute(pool)?;

        query(r"CREATE INDEX IF NOT EXISTS idx_instances_parent ON instances(parent_instance_id)")
            .execute(pool)?;

        query(
            r"
            CREATE TABLE IF NOT EXISTS executions (
                instance_id TEXT NOT NULL,
                execution_id INTEGER NOT NULL,
                status TEXT NOT NULL DEFAULT 'Running',
                output TEXT,
                duroxide_version_major INTEGER,
                duroxide_version_minor INTEGER,
                duroxide_version_patch INTEGER,
                started_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
                completed_at TIMESTAMP,
                PRIMARY KEY (instance_id, execution_id)
            )
            ",
        )
        .execute(pool)?;

        let column_exists: bool = query_scalar::<i64>(
            "SELECT COUNT(*) FROM pragma_table_info('executions') WHERE name = 'output'",
        )
        .fetch_one(pool)
        .unwrap_or(0)
            > 0;

        if !column_exists {
            query("ALTER TABLE executions ADD COLUMN output TEXT").execute(pool)?;
            debug!("Added output column to executions table");
        }

        let custom_status_on_instances: bool = query_scalar::<i64>(
            "SELECT COUNT(*) FROM pragma_table_info('instances') WHERE name = 'custom_status'",
        )
        .fetch_one(pool)
        .unwrap_or(0)
            > 0;

        if !custom_status_on_instances {
            query("ALTER TABLE instances ADD COLUMN custom_status TEXT").execute(pool)?;
            query(
                "ALTER TABLE instances ADD COLUMN custom_status_version INTEGER NOT NULL DEFAULT 0",
            )
            .execute(pool)?;
            debug!("Added custom_status columns to instances table");
        }

        query(
            r"
            CREATE TABLE IF NOT EXISTS history (
                instance_id TEXT NOT NULL,
                execution_id INTEGER NOT NULL,
                event_id INTEGER NOT NULL,
                event_type TEXT NOT NULL,
                event_data TEXT NOT NULL,
                created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
                PRIMARY KEY (instance_id, execution_id, event_id)
            )
            ",
        )
        .execute(pool)?;

        query(
            r"
            CREATE TABLE IF NOT EXISTS orchestrator_queue (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                instance_id TEXT NOT NULL,
                work_item TEXT NOT NULL,
                visible_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
                lock_token TEXT,
                locked_until TIMESTAMP,
                attempt_count INTEGER NOT NULL DEFAULT 0 CHECK(attempt_count >= 0),
                created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP
            )
            ",
        )
        .execute(pool)?;

        query(
            r"
            CREATE TABLE IF NOT EXISTS worker_queue (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                work_item TEXT NOT NULL,
                visible_at INTEGER NOT NULL DEFAULT 0,
                lock_token TEXT,
                locked_until TIMESTAMP,
                attempt_count INTEGER NOT NULL DEFAULT 0 CHECK(attempt_count >= 0),
                created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
                instance_id TEXT,
                execution_id TEXT,
                activity_id INTEGER,
                session_id TEXT,
                tag TEXT
            )
            ",
        )
        .execute(pool)?;

        query(
            r"
            CREATE TABLE IF NOT EXISTS instance_locks (
                instance_id TEXT PRIMARY KEY,
                lock_token TEXT NOT NULL,
                locked_until INTEGER NOT NULL,
                locked_at INTEGER NOT NULL
            )
            ",
        )
        .execute(pool)?;

        query("CREATE INDEX IF NOT EXISTS idx_orch_visible ON orchestrator_queue(visible_at, lock_token)")
            .execute(pool)?;
        query("CREATE INDEX IF NOT EXISTS idx_orch_instance ON orchestrator_queue(instance_id)")
            .execute(pool)?;
        query("CREATE INDEX IF NOT EXISTS idx_orch_lock ON orchestrator_queue(lock_token)")
            .execute(pool)?;
        query("CREATE INDEX IF NOT EXISTS idx_worker_available ON worker_queue(lock_token, id)")
            .execute(pool)?;
        query("CREATE INDEX IF NOT EXISTS idx_worker_ready_order ON worker_queue(visible_at, id)")
            .execute(pool)?;
        query(
            "CREATE INDEX IF NOT EXISTS idx_worker_identity ON worker_queue(instance_id, execution_id, activity_id)",
        )
        .execute(pool)?;

        query("CREATE INDEX IF NOT EXISTS idx_worker_queue_session ON worker_queue(session_id)")
            .execute(pool)?;

        query("CREATE INDEX IF NOT EXISTS idx_worker_queue_tag ON worker_queue(tag)")
            .execute(pool)?;

        query(
            r"
            CREATE TABLE IF NOT EXISTS sessions (
                session_id     TEXT PRIMARY KEY,
                worker_id      TEXT NOT NULL,
                locked_until   INTEGER NOT NULL,
                last_activity_at INTEGER NOT NULL
            )
            ",
        )
        .execute(pool)?;

        query(
            r"
            CREATE TABLE IF NOT EXISTS kv_store (
                instance_id TEXT NOT NULL,
                key TEXT NOT NULL,
                value TEXT NOT NULL,
                last_updated_at_ms INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (instance_id, key)
            )
            ",
        )
        .execute(pool)?;

        query(
            r"
            CREATE TABLE IF NOT EXISTS kv_delta (
                instance_id TEXT NOT NULL,
                key TEXT NOT NULL,
                value TEXT,
                last_updated_at_ms INTEGER NOT NULL,
                PRIMARY KEY (instance_id, key)
            )
            ",
        )
        .execute(pool)?;

        Ok(())
    }

    /// Generate a unique lock token
    fn generate_lock_token() -> String {
        format!("lock_{}", uuid::Uuid::new_v4())
    }

    /// Get current timestamp in milliseconds
    fn now_millis() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after UNIX epoch")
            .as_millis() as i64
    }

    /// Get a future timestamp in milliseconds, saturating at `i64::MAX`.
    fn timestamp_after(duration: Duration) -> i64 {
        let delay_ms = duration.as_millis().min(i64::MAX as u128) as i64;
        Self::now_millis().saturating_add(delay_ms)
    }

    /// Build a SQL WHERE clause fragment for tag filtering.
    ///
    /// Returns a SQL expression to be used as `AND ({clause})`.
    /// Uses positional parameters that must be bound AFTER any existing parameters
    /// in the query.
    fn build_tag_clause(filter: &TagFilter, start_param: usize) -> String {
        match filter {
            TagFilter::DefaultOnly => "q.tag IS NULL".to_string(),
            TagFilter::Tags(set) => {
                let placeholders: Vec<_> = (0..set.len())
                    .map(|i| format!("?{}", start_param + i))
                    .collect();
                format!("q.tag IN ({})", placeholders.join(", "))
            }
            TagFilter::DefaultAnd(set) => {
                let placeholders: Vec<_> = (0..set.len())
                    .map(|i| format!("?{}", start_param + i))
                    .collect();
                format!("(q.tag IS NULL OR q.tag IN ({}))", placeholders.join(", "))
            }
            TagFilter::Any => "1".to_string(),
            TagFilter::None => "0".to_string(),
        }
    }

    /// Collect tag values for binding to positional parameters.
    /// Returns a stable-ordered Vec of tag strings to bind.
    fn collect_tag_values(filter: &TagFilter) -> Vec<String> {
        match filter {
            TagFilter::Tags(set) | TagFilter::DefaultAnd(set) => {
                let mut v: Vec<String> = set.iter().cloned().collect();
                v.sort();
                v
            }
            _ => Vec::new(),
        }
    }

    /// Read history within a transaction
    fn read_history_in_tx(
        tx: &Connection,
        instance: &str,
        execution_id: Option<u64>,
    ) -> Result<Vec<Event>, DbError> {
        let execution_id = match execution_id {
            Some(id) => id as i64,
            None => query_scalar::<i64>(
                "SELECT COALESCE(MAX(execution_id), 1) FROM executions WHERE instance_id = ?",
            )
            .bind(instance)
            .fetch_one(tx)?,
        };

        let rows = query(
            r"
            SELECT event_data 
            FROM history 
            WHERE instance_id = ? AND execution_id = ?
            ORDER BY event_id
            ",
        )
        .bind(instance)
        .bind(execution_id)
        .fetch_all(tx)?;

        let mut events = Vec::new();
        for (idx, row) in rows.iter().enumerate() {
            let event_data: String = row.try_get("event_data")?;
            let event: Event = serde_json::from_str::<Event>(&event_data).map_err(|e| {
                DbError::Protocol(format!(
                    "Failed to deserialize history event at position {idx} for instance '{instance}' execution {execution_id}: {e}"
                ))
            })?;
            events.push(event);
        }

        Ok(events)
    }

    /// Load KV snapshot within an existing transaction.
    fn get_kv_snapshot_in_tx(
        tx: &Connection,
        instance: &str,
    ) -> Result<std::collections::HashMap<String, duroxide::providers::KvEntry>, ProviderError>
    {
        let rows =
            query("SELECT key, value, last_updated_at_ms FROM kv_store WHERE instance_id = ?")
                .bind(instance)
                .fetch_all(tx)
                .map_err(|e| Self::db_error("get_kv_snapshot_in_tx", e))?;

        let mut map = std::collections::HashMap::new();
        for row in rows {
            let k: String = row
                .try_get("key")
                .map_err(|e| Self::db_error("get_kv_snapshot_in_tx", e))?;
            let v: String = row
                .try_get("value")
                .map_err(|e| Self::db_error("get_kv_snapshot_in_tx", e))?;
            let ts: i64 = row
                .try_get("last_updated_at_ms")
                .map_err(|e| Self::db_error("get_kv_snapshot_in_tx", e))?;
            map.insert(
                k,
                duroxide::providers::KvEntry {
                    value: v,
                    last_updated_at_ms: ts as u64,
                },
            );
        }
        Ok(map)
    }

    /// Append history within a transaction
    fn append_history_in_tx(
        tx: &Connection,
        instance: &str,
        execution_id: u64,
        events: Vec<Event>,
    ) -> Result<(), DbError> {
        for event in &events {
            if event.event_id() == 0 {
                return Err(DbError::Protocol("event_id must be set by runtime".into()));
            }
        }

        for event in &events {
            let event_type = match &event.kind {
                EventKind::OrchestrationStarted { .. } => "OrchestrationStarted",
                EventKind::OrchestrationCompleted { .. } => "OrchestrationCompleted",
                EventKind::OrchestrationFailed { .. } => "OrchestrationFailed",
                EventKind::OrchestrationContinuedAsNew { .. } => "OrchestrationContinuedAsNew",
                EventKind::ActivityScheduled { .. } => "ActivityScheduled",
                EventKind::ActivityCompleted { .. } => "ActivityCompleted",
                EventKind::ActivityFailed { .. } => "ActivityFailed",
                EventKind::ActivityCancelRequested { .. } => "ActivityCancelRequested",
                EventKind::TimerCreated { .. } => "TimerCreated",
                EventKind::TimerFired { .. } => "TimerFired",
                EventKind::ExternalSubscribed { .. } => "ExternalSubscribed",
                EventKind::ExternalEvent { .. } => "ExternalEvent",
                EventKind::SubOrchestrationScheduled { .. } => "SubOrchestrationScheduled",
                EventKind::SubOrchestrationCompleted { .. } => "SubOrchestrationCompleted",
                EventKind::SubOrchestrationFailed { .. } => "SubOrchestrationFailed",
                EventKind::SubOrchestrationCancelRequested { .. } => {
                    "SubOrchestrationCancelRequested"
                }
                EventKind::OrchestrationCancelRequested { .. } => "OrchestrationCancelRequested",
                EventKind::ExternalSubscribedCancelled { .. } => "ExternalSubscribedCancelled",
                EventKind::QueueSubscribed { .. } => "ExternalSubscribedPersistent",
                EventKind::QueueEventDelivered { .. } => "ExternalEventPersistent",
                EventKind::QueueSubscriptionCancelled { .. } => {
                    "ExternalSubscribedPersistentCancelled"
                }
                EventKind::OrchestrationChained { .. } => "OrchestrationChained",
                EventKind::CustomStatusUpdated { .. } => "CustomStatusUpdated",
                EventKind::KeyValueSet { .. } => "KeyValueSet",
                EventKind::KeyValueCleared { .. } => "KeyValueCleared",
                EventKind::KeyValuesCleared => "KeyValuesCleared",
            };

            let event_data = serde_json::to_string(&event)
                .expect("Event serialization should never fail - this is a programming error");
            let event_id = event.event_id() as i64;

            query(
                r"
                INSERT INTO history (instance_id, execution_id, event_id, event_type, event_data)
                VALUES (?, ?, ?, ?, ?)
                ",
            )
            .bind(instance)
            .bind(execution_id as i64)
            .bind(event_id)
            .bind(event_type)
            .bind(event_data)
            .execute(tx)?;
        }

        Ok(())
    }

    fn fetch_orchestration_item(
        conn: &mut Connection,
        lock_timeout: Duration,
        _poll_timeout: Duration,
        filter: Option<&DispatcherCapabilityFilter>,
    ) -> Result<Option<(OrchestrationItem, String, u32)>, ProviderError> {
        let tx = Self::begin_write_transaction(conn, "fetch_orchestration_item")?;
        let now_ms = Self::now_millis();

        let row = if let Some(cap_filter) = filter {
            let range = if let Some(r) = cap_filter.supported_duroxide_versions.first() {
                r
            } else {
                tx.commit()
                    .map_err(|e| Self::db_error("fetch_orchestration_item", e))?;
                return Ok(None);
            };

            let min_packed = range.min.major as i64 * 1_000_000
                + range.min.minor as i64 * 1_000
                + range.min.patch as i64;
            let max_packed = range.max.major as i64 * 1_000_000
                + range.max.minor as i64 * 1_000
                + range.max.patch as i64;

            query(
                r"
                SELECT q.instance_id
                FROM orchestrator_queue q
                LEFT JOIN instance_locks il ON q.instance_id = il.instance_id
                LEFT JOIN instances i ON q.instance_id = i.instance_id
                LEFT JOIN executions e ON i.instance_id = e.instance_id AND i.current_execution_id = e.execution_id
                WHERE q.visible_at <= ?1
                  AND (il.instance_id IS NULL OR il.locked_until <= ?1)
                  AND (
                    e.duroxide_version_major IS NULL
                    OR (e.duroxide_version_major * 1000000 + e.duroxide_version_minor * 1000 + e.duroxide_version_patch) BETWEEN ?2 AND ?3
                  )
                ORDER BY q.id
                LIMIT 1
                ",
            )
            .bind(now_ms)
            .bind(min_packed)
            .bind(max_packed)
            .fetch_optional(&tx)
            .map_err(|e| Self::db_error("fetch_orchestration_item", e))?
        } else {
            query(
                r"
                SELECT q.instance_id
                FROM orchestrator_queue q
                LEFT JOIN instance_locks il ON q.instance_id = il.instance_id
                WHERE q.visible_at <= ?1
                  AND (il.instance_id IS NULL OR il.locked_until <= ?1)
                ORDER BY q.id
                LIMIT 1
                ",
            )
            .bind(now_ms)
            .fetch_optional(&tx)
            .map_err(|e| Self::db_error("fetch_orchestration_item", e))?
        };

        if row.is_none() {
            let msg_count: Option<i64> = query_scalar("SELECT COUNT(*) FROM orchestrator_queue")
                .fetch_one(&tx)
                .map_err(|e| Self::db_error("fetch_orchestration_item", e))?;
            tracing::debug!(
                target = "duroxide::providers::sqlite",
                total_messages=?msg_count,
                "No available instances"
            );
            tx.rollback().ok();
            return Ok(None);
        }

        let instance_id: String = row
            .ok_or_else(|| {
                ProviderError::permanent("fetch_orchestration_item", "No instance found")
            })?
            .try_get("instance_id")
            .map_err(|e| {
                ProviderError::permanent(
                    "fetch_orchestration_item",
                    format!("Failed to get instance_id: {e}"),
                )
            })?;
        tracing::debug!(target="duroxide::providers::sqlite", instance_id=%instance_id, "Selected available instance");

        let lock_token = Self::generate_lock_token();
        let locked_until = Self::timestamp_after(lock_timeout);

        let lock_result = query(
            r"
            INSERT INTO instance_locks (instance_id, lock_token, locked_until, locked_at)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(instance_id) DO UPDATE
            SET lock_token = ?2, locked_until = ?3, locked_at = ?4
            WHERE locked_until <= ?4
            ",
        )
        .bind(&instance_id)
        .bind(&lock_token)
        .bind(locked_until)
        .bind(now_ms)
        .execute(&tx);

        match lock_result {
            Ok(result) => {
                let affected = result.rows_affected();
                tracing::debug!(target="duroxide::providers::sqlite", instance=%instance_id, rows_affected=affected, "Instance lock result");
                if affected == 0 {
                    tracing::debug!(target="duroxide::providers::sqlite", instance=%instance_id, "Failed to acquire instance lock (already locked)");
                    tx.rollback().ok();
                    return Ok(None);
                }
            }
            Err(e) => {
                tracing::debug!(target="duroxide::providers::sqlite", instance=%instance_id, error=%e.to_string(), "Error acquiring instance lock");
                tx.rollback().ok();
                return Err(Self::db_error("fetch_orchestration_item", e));
            }
        }

        let update_result = query(
            r"
            UPDATE orchestrator_queue
            SET lock_token = ?1, attempt_count = attempt_count + 1
            WHERE instance_id = ?2 AND visible_at <= ?3
            ",
        )
        .bind(&lock_token)
        .bind(&instance_id)
        .bind(now_ms)
        .execute(&tx)
        .map_err(|e| Self::db_error("fetch_orchestration_item", e))?;

        let messages = query(
            r"
            SELECT id, work_item, attempt_count
            FROM orchestrator_queue
            WHERE lock_token = ?1
            ORDER BY id
            ",
        )
        .bind(&lock_token)
        .fetch_all(&tx)
        .map_err(|e| Self::db_error("fetch_orchestration_item", e))?;
        tracing::debug!(target="duroxide::providers::sqlite", message_count=%messages.len(), rows_updated=%update_result.rows_affected(), instance=%instance_id, "Fetched and marked messages for locked instance");

        if messages.is_empty() {
            query("DELETE FROM instance_locks WHERE instance_id = ?")
                .bind(&instance_id)
                .execute(&tx)
                .ok();
            tx.rollback().ok();
            return Ok(None);
        }

        let mut max_attempt_count: u32 = 0;
        let work_items: Vec<WorkItem> = messages
            .iter()
            .filter_map(|r| {
                if let Ok(attempt_count) = r.try_get::<i64, _>("attempt_count") {
                    max_attempt_count = max_attempt_count.max(attempt_count as u32);
                }
                r.try_get::<String, _>("work_item")
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
            })
            .collect();

        let instance_info = query(
            r"
            SELECT i.orchestration_name, i.orchestration_version, i.current_execution_id
            FROM instances i
            WHERE i.instance_id = ?1
            ",
        )
        .bind(&instance_id)
        .fetch_optional(&tx)
        .map_err(|e| Self::db_error("fetch_orchestration_item", e))?;

        let (orchestration_name, orchestration_version, current_execution_id, history) =
            if let Some(info) = instance_info {
                let name: String = info.try_get("orchestration_name").map_err(|e| {
                    ProviderError::permanent(
                        "fetch_orchestration_item",
                        format!("Failed to get orchestration_name: {e}"),
                    )
                })?;
                let version: Option<String> = info.try_get("orchestration_version").ok();
                let exec_id: i64 = info.try_get("current_execution_id").map_err(|e| {
                    ProviderError::permanent(
                        "fetch_orchestration_item",
                        format!("Failed to get current_execution_id: {e}"),
                    )
                })?;

                let hist_result = Self::read_history_in_tx(&tx, &instance_id, Some(exec_id as u64));

                match hist_result {
                    Ok(hist) => {
                        let version = version.unwrap_or_else(|| {
                        debug_assert!(
                            !hist
                                .iter()
                                .any(|e| matches!(&e.kind, EventKind::OrchestrationStarted { .. })),
                            "Instance exists with NULL version but history contains OrchestrationStarted event"
                        );
                        "unknown".to_string()
                    });

                        (name, version, exec_id as u64, hist)
                    }
                    Err(e) => {
                        let error_msg = format!("Failed to deserialize history: {e}");
                        tracing::warn!(
                            target = "duroxide::providers::sqlite",
                            instance = %instance_id,
                            error = %error_msg,
                            "History deserialization failed, returning item with history_error"
                        );

                        let version = version.unwrap_or_else(|| "unknown".to_string());

                        tx.commit()
                            .map_err(|ce| Self::db_error("fetch_orchestration_item", ce))?;

                        return Ok(Some((
                            OrchestrationItem {
                                instance: instance_id,
                                orchestration_name: name,
                                execution_id: exec_id as u64,
                                version,
                                history: vec![],
                                messages: work_items,
                                history_error: Some(error_msg),
                                kv_snapshot: std::collections::HashMap::new(),
                            },
                            lock_token,
                            max_attempt_count,
                        )));
                    }
                }
            } else {
                let hist = Self::read_history_in_tx(&tx, &instance_id, None).unwrap_or_default();
                if let Some(first_started) = hist.iter().find_map(|e| {
                    if let EventKind::OrchestrationStarted { name, version, .. } = &e.kind {
                        Some((name.clone(), version.clone()))
                    } else {
                        None
                    }
                }) {
                    let (name, version) = first_started;
                    (name, version, 1u64, hist)
                } else if let Some(start_item) = work_items.iter().find(|item| {
                    matches!(
                        item,
                        WorkItem::StartOrchestration { .. } | WorkItem::ContinueAsNew { .. }
                    )
                }) {
                    let (orchestration, version) = match start_item {
                        WorkItem::StartOrchestration {
                            orchestration,
                            version,
                            ..
                        }
                        | WorkItem::ContinueAsNew {
                            orchestration,
                            version,
                            ..
                        } => (orchestration.clone(), version.clone()),
                        _ => unreachable!(),
                    };
                    (
                        orchestration,
                        version.unwrap_or_else(|| "unknown".to_string()),
                        1u64,
                        Vec::new(),
                    )
                } else {
                    let all_queue_messages = work_items
                        .iter()
                        .all(|item| matches!(item, WorkItem::QueueMessage { .. }));
                    if all_queue_messages {
                        let message_count = work_items.len();
                        tracing::warn!(
                            target="duroxide::providers::sqlite",
                            instance=%instance_id,
                            message_count,
                            "Dropping orphan queue messages — events enqueued before orchestration started are not supported"
                        );
                        query("DELETE FROM orchestrator_queue WHERE lock_token = ?1")
                            .bind(&lock_token)
                            .execute(&tx)
                            .map_err(|e| Self::db_error("fetch_orchestration_item", e))?;
                        query("DELETE FROM instance_locks WHERE lock_token = ?1")
                            .bind(&lock_token)
                            .execute(&tx)
                            .map_err(|e| Self::db_error("fetch_orchestration_item", e))?;
                        tx.commit()
                            .map_err(|e| Self::db_error("fetch_orchestration_item", e))?;
                        return Ok(None);
                    }

                    tracing::debug!(
                        target="duroxide::providers::sqlite",
                        instance=%instance_id,
                        message_count=work_items.len(),
                        "Work items without orchestration context; releasing for retry"
                    );
                    tx.rollback().ok();
                    return Ok(None);
                }
            };

        let kv_snapshot = Self::get_kv_snapshot_in_tx(&tx, &instance_id)?;

        tx.commit()
            .map_err(|e| Self::db_error("fetch_orchestration_item", e))?;

        debug!(
            instance = %instance_id,
            messages = work_items.len(),
            history_len = history.len(),
            kv_keys = kv_snapshot.len(),
            "Fetched orchestration item"
        );

        Ok(Some((
            OrchestrationItem {
                instance: instance_id,
                orchestration_name,
                execution_id: current_execution_id,
                version: orchestration_version,
                messages: work_items,
                history,
                history_error: None,
                kv_snapshot,
            },
            lock_token,
            max_attempt_count,
        )))
    }

    fn ack_orchestration_item(
        conn: &mut Connection,
        lock_token: &str,
        execution_id: u64,
        history_delta: Vec<Event>,
        worker_items: Vec<WorkItem>,
        orchestrator_items: Vec<WorkItem>,
        metadata: duroxide::providers::ExecutionMetadata,
        cancelled_activities: Vec<ScheduledActivityIdentifier>,
    ) -> Result<(), ProviderError> {
        let tx = Self::begin_write_transaction(conn, "ack_orchestration_item")?;

        let row = query("SELECT instance_id FROM instance_locks WHERE lock_token = ?")
            .bind(lock_token)
            .fetch_optional(&tx)
            .map_err(|e| Self::db_error("list_instances", e))?
            .ok_or_else(|| {
                ProviderError::permanent("ack_orchestration_item", "Invalid lock token")
            })?;

        let instance_id: String = row.try_get("instance_id").map_err(|e| {
            ProviderError::permanent(
                "ack_orchestration_item",
                format!("Failed to decode instance_id: {e}"),
            )
        })?;

        query("DELETE FROM orchestrator_queue WHERE lock_token = ?")
            .bind(lock_token)
            .execute(&tx)
            .map_err(|e| Self::db_error("list_instances", e))?;

        debug!(
            instance = %instance_id,
            execution_id = %execution_id,
            history_delta_len = %history_delta.len(),
            "Acking with explicit execution_id"
        );

        if let (Some(name), Some(version)) = (
            &metadata.orchestration_name,
            &metadata.orchestration_version,
        ) {
            query(
                r"
                INSERT OR IGNORE INTO instances
                (instance_id, orchestration_name, orchestration_version, current_execution_id, parent_instance_id)
                VALUES (?, ?, ?, ?, ?)
                ",
            )
            .bind(&instance_id)
            .bind(name)
            .bind(version.as_str())
            .bind(execution_id as i64)
            .bind(&metadata.parent_instance_id)
            .execute(&tx)
            .map_err(|e| Self::db_error("list_instances", e))?;

            query(
                r"
                UPDATE instances
                SET orchestration_name = ?, orchestration_version = ?
                WHERE instance_id = ?
                ",
            )
            .bind(name)
            .bind(version)
            .bind(&instance_id)
            .execute(&tx)
            .map_err(|e| Self::db_error("list_instances", e))?;
        }

        query(
            r"
            INSERT OR IGNORE INTO executions (instance_id, execution_id, status)
            VALUES (?, ?, 'Running')
            ",
        )
        .bind(&instance_id)
        .bind(execution_id as i64)
        .execute(&tx)
        .map_err(|e| Self::db_error("ack_orchestration_item", e))?;

        if let Some(pinned) = &metadata.pinned_duroxide_version {
            query(
                r"
                UPDATE executions
                SET duroxide_version_major = ?, duroxide_version_minor = ?, duroxide_version_patch = ?
                WHERE instance_id = ? AND execution_id = ?
                ",
            )
            .bind(pinned.major as i64)
            .bind(pinned.minor as i64)
            .bind(pinned.patch as i64)
            .bind(&instance_id)
            .bind(execution_id as i64)
            .execute(&tx)
            .map_err(|e| Self::db_error("ack_orchestration_item", e))?;
        }

        query(
            r"
            UPDATE instances 
            SET current_execution_id = MAX(current_execution_id, ?)
            WHERE instance_id = ?
            ",
        )
        .bind(execution_id as i64)
        .bind(&instance_id)
        .execute(&tx)
        .map_err(|e| Self::db_error("list_instances", e))?;

        if !history_delta.is_empty() {
            debug!(
                instance = %instance_id,
                events = history_delta.len(),
                first_event = ?history_delta.first().map(std::mem::discriminant),
                "Appending history delta"
            );
            Self::append_history_in_tx(&tx, &instance_id, execution_id, history_delta.clone())
                .map_err(|e| {
                    ProviderError::permanent(
                        "ack_orchestration_item",
                        format!("Failed to append history: {e}"),
                    )
                })?;
        }

        if let Some(status) = &metadata.status {
            let now_ms = Self::now_millis();
            query(
                r"
                UPDATE executions 
                SET status = ?, output = ?, completed_at = ?
                WHERE instance_id = ? AND execution_id = ?
                ",
            )
            .bind(status)
            .bind(&metadata.output)
            .bind(now_ms)
            .bind(&instance_id)
            .bind(execution_id as i64)
            .execute(&tx)
            .map_err(|e| Self::db_error("ack_orchestration_item", e))?;

            debug!(
                instance = %instance_id,
                execution_id = %execution_id,
                status = %status,
                "Updated execution status and output from metadata"
            );
        }

        let custom_status_from_delta = history_delta.iter().rev().find_map(|e| match &e.kind {
            EventKind::CustomStatusUpdated { status } => Some(status.clone()),
            _ => None,
        });

        match custom_status_from_delta {
            Some(Some(custom_status)) => {
                query(
                    r"
                    UPDATE instances 
                    SET custom_status = ?, custom_status_version = custom_status_version + 1
                    WHERE instance_id = ?
                    ",
                )
                .bind(&custom_status)
                .bind(&instance_id)
                .execute(&tx)
                .map_err(|e| Self::db_error("ack_orchestration_item", e))?;

                debug!(
                    instance = %instance_id,
                    custom_status = %custom_status,
                    "Updated custom_status from history event"
                );
            }
            Some(None) => {
                query(
                    r"
                    UPDATE instances 
                    SET custom_status = NULL, custom_status_version = custom_status_version + 1
                    WHERE instance_id = ?
                    ",
                )
                .bind(&instance_id)
                .execute(&tx)
                .map_err(|e| Self::db_error("ack_orchestration_item", e))?;

                debug!(
                    instance = %instance_id,
                    "Cleared custom_status from history event"
                );
            }
            None => {}
        }

        for event in &history_delta {
            match &event.kind {
                EventKind::KeyValueSet {
                    key,
                    value,
                    last_updated_at_ms,
                } => {
                    query(
                        r"
                        INSERT INTO kv_delta (instance_id, key, value, last_updated_at_ms)
                        VALUES (?, ?, ?, ?)
                        ON CONFLICT(instance_id, key)
                        DO UPDATE SET value = excluded.value, last_updated_at_ms = excluded.last_updated_at_ms
                        ",
                    )
                    .bind(&instance_id)
                    .bind(key)
                    .bind(value)
                    .bind(*last_updated_at_ms as i64)
                    .execute(&tx)
                    .map_err(|e| Self::db_error("ack_orchestration_item", e))?;
                }
                EventKind::KeyValueCleared { key } => {
                    query(
                        r"
                        INSERT INTO kv_delta (instance_id, key, value, last_updated_at_ms)
                        VALUES (?, ?, NULL, ?)
                        ON CONFLICT(instance_id, key)
                        DO UPDATE SET value = NULL, last_updated_at_ms = excluded.last_updated_at_ms
                        ",
                    )
                    .bind(&instance_id)
                    .bind(key)
                    .bind(Self::now_millis())
                    .execute(&tx)
                    .map_err(|e| Self::db_error("ack_orchestration_item", e))?;
                }
                EventKind::KeyValuesCleared => {
                    let clear_ts = Self::now_millis();
                    query("UPDATE kv_delta SET value = NULL, last_updated_at_ms = ? WHERE instance_id = ?")
                        .bind(clear_ts)
                        .bind(&instance_id)
                        .execute(&tx)
                        .map_err(|e| Self::db_error("ack_orchestration_item", e))?;
                    query(
                        r"
                        INSERT OR IGNORE INTO kv_delta (instance_id, key, value, last_updated_at_ms)
                        SELECT instance_id, key, NULL, ? FROM kv_store WHERE instance_id = ?
                        ",
                    )
                    .bind(clear_ts)
                    .bind(&instance_id)
                    .execute(&tx)
                    .map_err(|e| Self::db_error("ack_orchestration_item", e))?;
                }
                _ => {}
            }
        }

        let is_terminal = metadata
            .status
            .as_deref()
            .is_some_and(|s| s == "Completed" || s == "ContinuedAsNew" || s == "Failed");
        if is_terminal {
            query(
                r"
                INSERT INTO kv_store (instance_id, key, value, last_updated_at_ms)
                SELECT instance_id, key, value, last_updated_at_ms
                FROM kv_delta
                WHERE instance_id = ? AND value IS NOT NULL
                ON CONFLICT(instance_id, key)
                DO UPDATE SET value = excluded.value, last_updated_at_ms = excluded.last_updated_at_ms
                ",
            )
            .bind(&instance_id)
            .execute(&tx)
            .map_err(|e| Self::db_error("ack_orchestration_item", e))?;

            query(
                r"
                DELETE FROM kv_store
                WHERE instance_id = ?
                AND key IN (SELECT key FROM kv_delta WHERE instance_id = ? AND value IS NULL)
                ",
            )
            .bind(&instance_id)
            .bind(&instance_id)
            .execute(&tx)
            .map_err(|e| Self::db_error("ack_orchestration_item", e))?;

            query("DELETE FROM kv_delta WHERE instance_id = ?")
                .bind(&instance_id)
                .execute(&tx)
                .map_err(|e| Self::db_error("ack_orchestration_item", e))?;
        }

        debug!(
            instance = %instance_id,
            count = worker_items.len(),
            "Enqueuing worker items"
        );
        let now_ms = Self::now_millis();
        for item in worker_items {
            let (activity_instance, activity_execution_id, activity_id, session_id, tag) =
                match &item {
                    WorkItem::ActivityExecute {
                        instance,
                        execution_id,
                        id,
                        session_id,
                        tag,
                        ..
                    } => (
                        Some(instance.as_str()),
                        Some(*execution_id),
                        Some(*id),
                        session_id.as_deref(),
                        tag.as_deref(),
                    ),
                    _ => (None, None, None, None, None),
                };

            let work_item = serde_json::to_string(&item).map_err(|e| {
                ProviderError::permanent(
                    "enqueue_for_orchestrator",
                    format!("Serialization error: {e}"),
                )
            })?;
            query(
                r"
                INSERT INTO worker_queue (work_item, visible_at, instance_id, execution_id, activity_id, session_id, tag)
                VALUES (?, ?, ?, ?, ?, ?, ?)
                ",
            )
            .bind(work_item)
            .bind(now_ms)
            .bind(activity_instance)
            .bind(activity_execution_id.map(|e| e as i64))
            .bind(activity_id.map(|a| a as i64))
            .bind(session_id)
            .bind(tag)
            .execute(&tx)
            .map_err(|e| Self::db_error("list_instances", e))?;
        }

        if !cancelled_activities.is_empty() {
            debug!(
                instance = %instance_id,
                count = cancelled_activities.len(),
                "Cancelling activities via lock stealing"
            );

            let placeholders: Vec<String> = cancelled_activities
                .iter()
                .enumerate()
                .map(|(i, _)| format!("(?{}, ?{}, ?{})", i * 3 + 1, i * 3 + 2, i * 3 + 3))
                .collect();
            let sql = format!(
                "DELETE FROM worker_queue WHERE (instance_id, execution_id, activity_id) IN (VALUES {})",
                placeholders.join(", ")
            );

            let mut statement = query(&sql);
            for activity in &cancelled_activities {
                statement = statement
                    .bind(&activity.instance)
                    .bind(activity.execution_id as i64)
                    .bind(activity.activity_id as i64);
            }
            statement
                .execute(&tx)
                .map_err(|e| Self::db_error("ack_orchestration_item", e))?;
        }

        for item in orchestrator_items {
            let work_item = serde_json::to_string(&item).map_err(|e| {
                ProviderError::permanent(
                    "enqueue_for_orchestrator",
                    format!("Serialization error: {e}"),
                )
            })?;
            let instance = match &item {
                WorkItem::StartOrchestration { instance, .. }
                | WorkItem::ActivityCompleted { instance, .. }
                | WorkItem::ActivityFailed { instance, .. }
                | WorkItem::TimerFired { instance, .. }
                | WorkItem::ExternalRaised { instance, .. }
                | WorkItem::QueueMessage { instance, .. }
                | WorkItem::CancelInstance { instance, .. }
                | WorkItem::ContinueAsNew { instance, .. } => instance,
                WorkItem::SubOrchCompleted {
                    parent_instance, ..
                }
                | WorkItem::SubOrchFailed {
                    parent_instance, ..
                } => parent_instance,
                _ => continue,
            };
            tracing::debug!(target = "duroxide::providers::sqlite", instance=%instance, ?item, "enqueue orchestrator item in ack");

            let visible_at = match &item {
                WorkItem::TimerFired { fire_at_ms, .. } => *fire_at_ms as i64,
                _ => Self::now_millis(),
            };

            query("INSERT INTO orchestrator_queue (instance_id, work_item, visible_at) VALUES (?, ?, ?)")
                .bind(instance)
                .bind(work_item)
                .bind(visible_at)
                .execute(&tx)
                .map_err(|e| Self::db_error("list_instances", e))?;
        }

        let now_ms = Self::now_millis();
        let lock_valid = query_scalar::<i64>(
            r"
            SELECT COUNT(*) FROM instance_locks 
            WHERE instance_id = ? AND lock_token = ? AND locked_until > ?
            ",
        )
        .bind(&instance_id)
        .bind(lock_token)
        .bind(now_ms)
        .fetch_one(&tx)
        .map_err(|e| Self::db_error("list_instances", e))?;

        if lock_valid == 0 {
            tracing::warn!(
                instance = %instance_id,
                lock_token = %lock_token,
                "Instance lock expired or invalid, aborting ack"
            );
            tx.rollback().ok();
            return Err(ProviderError::permanent(
                "ack_orchestration_item",
                "Instance lock expired",
            ));
        }

        query("DELETE FROM instance_locks WHERE instance_id = ? AND lock_token = ?")
            .bind(&instance_id)
            .bind(lock_token)
            .execute(&tx)
            .map_err(|e| Self::db_error("list_instances", e))?;

        tx.commit()
            .map_err(|e| Self::db_error("list_instances", e))?;

        debug!(
            instance = %instance_id,
            "Acknowledged orchestration item and released lock"
        );

        Ok(())
    }

    fn read(conn: &mut Connection, instance: &str) -> Result<Vec<Event>, ProviderError> {
        let conn = Ok::<_, DbError>(&mut *conn).map_err(|e| Self::db_error("read", e))?;

        let execution_id: i64 = query_scalar::<i64>(
            "SELECT COALESCE(MAX(execution_id), 1) FROM executions WHERE instance_id = ?",
        )
        .bind(instance)
        .fetch_one(&*conn)
        .map_err(|e| Self::db_error("read", e))?;

        let rows = query(
            r"
            SELECT event_data 
            FROM history 
            WHERE instance_id = ? AND execution_id = ?
            ORDER BY event_id
            ",
        )
        .bind(instance)
        .bind(execution_id)
        .fetch_all(&*conn)
        .map_err(|e| Self::db_error("read", e))?;

        let mut events = Vec::new();
        for row in rows {
            let event_data: String = row.try_get("event_data").map_err(|e| {
                ProviderError::permanent("read", format!("Failed to get event_data: {e}"))
            })?;
            let event: Event = serde_json::from_str(&event_data).map_err(|e| {
                ProviderError::permanent("read", format!("Failed to deserialize event: {e}"))
            })?;
            events.push(event);
        }

        Ok(events)
    }

    fn read_with_execution(
        conn: &mut Connection,
        instance: &str,
        execution_id: u64,
    ) -> Result<Vec<Event>, ProviderError> {
        let conn =
            Ok::<_, DbError>(&mut *conn).map_err(|e| Self::db_error("read_with_execution", e))?;

        let rows = query(
            r"
            SELECT event_data 
            FROM history 
            WHERE instance_id = ? AND execution_id = ?
            ORDER BY event_id
            ",
        )
        .bind(instance)
        .bind(execution_id as i64)
        .fetch_all(&*conn)
        .map_err(|e| Self::db_error("read_with_execution", e))?;

        let mut events = Vec::new();
        for row in rows {
            let event_data: String = row.try_get("event_data").map_err(|e| {
                ProviderError::permanent(
                    "read_with_execution",
                    format!("Failed to get event_data: {e}"),
                )
            })?;
            let event: Event = serde_json::from_str(&event_data).map_err(|e| {
                ProviderError::permanent(
                    "read_with_execution",
                    format!("Failed to deserialize event: {e}"),
                )
            })?;
            events.push(event);
        }

        Ok(events)
    }

    fn append_with_execution(
        conn: &mut Connection,
        instance: &str,
        execution_id: u64,
        new_events: Vec<Event>,
    ) -> Result<(), ProviderError> {
        let tx = conn
            .transaction()
            .map_err(DbError::from)
            .map_err(|e| Self::db_error("append_with_execution", e))?;

        Self::append_history_in_tx(&tx, instance, execution_id, new_events).map_err(|e| {
            ProviderError::permanent(
                "append_with_execution",
                format!("Failed to append history: {e}"),
            )
        })?;

        tx.commit()
            .map_err(|e| Self::db_error("append_with_execution", e))?;
        Ok(())
    }

    fn enqueue_for_orchestrator(
        conn: &mut Connection,
        item: WorkItem,
        delay: Option<Duration>,
    ) -> Result<(), ProviderError> {
        Self::enqueue_orchestrator_work_with_delay(conn, item, delay)
    }

    fn enqueue_for_worker(conn: &mut Connection, item: WorkItem) -> Result<(), ProviderError> {
        tracing::debug!(target: "duroxide::providers::sqlite", ?item, "enqueue_for_worker");

        let (activity_instance, activity_execution_id, activity_id, session_id, tag) = match &item {
            WorkItem::ActivityExecute {
                instance,
                execution_id,
                id,
                session_id,
                tag,
                ..
            } => (
                Some(instance.as_str()),
                Some(*execution_id),
                Some(*id),
                session_id.as_deref(),
                tag.as_deref(),
            ),
            _ => (None, None, None, None, None),
        };

        let work_item = serde_json::to_string(&item).map_err(|e| {
            ProviderError::permanent("enqueue_for_worker", format!("Serialization error: {e}"))
        })?;
        let now_ms = Self::now_millis();

        query(
            r"
            INSERT INTO worker_queue (work_item, visible_at, instance_id, execution_id, activity_id, session_id, tag)
            VALUES (?, ?, ?, ?, ?, ?, ?)
            ",
        )
        .bind(work_item)
        .bind(now_ms)
        .bind(activity_instance)
        .bind(activity_execution_id.map(|e| e as i64))
        .bind(activity_id.map(|a| a as i64))
        .bind(session_id)
        .bind(tag)
        .execute(&*conn)
        .map_err(|e| Self::db_error("enqueue_for_worker", e))?;

        Ok(())
    }

    fn fetch_work_item(
        conn: &mut Connection,
        lock_timeout: Duration,
        _poll_timeout: Duration,
        session: Option<&SessionFetchConfig>,
        tag_filter: &TagFilter,
    ) -> Result<Option<(WorkItem, String, u32)>, ProviderError> {
        if matches!(tag_filter, TagFilter::None) {
            return Ok(None);
        }

        let tx = Self::begin_write_transaction(conn, "fetch_work_item")?;

        let lock_token = Self::generate_lock_token();
        let locked_until = Self::timestamp_after(lock_timeout);

        tracing::debug!(
            "Worker dequeue: looking for available items, locked_until will be {}",
            locked_until
        );

        let now_ms = Self::now_millis();

        let tag_start_param = if session.is_some() { 3 } else { 2 };
        let tag_clause = Self::build_tag_clause(tag_filter, tag_start_param);
        let tag_values = Self::collect_tag_values(tag_filter);

        let next_item = if let Some(config) = session {
            let sql = format!(
                r"
                SELECT q.id, q.work_item, q.attempt_count, q.session_id
                FROM worker_queue q
                LEFT JOIN sessions s ON s.session_id = q.session_id AND s.locked_until > ?1
                WHERE q.visible_at <= ?1
                  AND (q.lock_token IS NULL OR q.locked_until <= ?1)
                  AND (
                    q.session_id IS NULL
                    OR s.worker_id = ?2
                    OR s.session_id IS NULL
                  )
                  AND ({tag_clause})
                ORDER BY q.visible_at, q.id
                LIMIT 1
                ",
            );
            let mut statement = query(&sql).bind(now_ms).bind(&config.owner_id);
            for val in &tag_values {
                statement = statement.bind(val.as_str());
            }
            statement
                .fetch_optional(&tx)
                .map_err(|e| Self::db_error("fetch_work_item", e))?
        } else {
            let sql = format!(
                r"
                SELECT q.id, q.work_item, q.attempt_count, q.session_id FROM worker_queue q
                WHERE q.visible_at <= ?1
                  AND (q.lock_token IS NULL OR q.locked_until <= ?1)
                  AND q.session_id IS NULL
                  AND ({tag_clause})
                ORDER BY q.visible_at, q.id
                LIMIT 1
                ",
            );
            let mut statement = query(&sql).bind(now_ms);
            for val in &tag_values {
                statement = statement.bind(val.as_str());
            }
            statement
                .fetch_optional(&tx)
                .map_err(|e| Self::db_error("fetch_work_item", e))?
        };

        let Some(next_item) = next_item else {
            tracing::debug!("Worker dequeue: no available items found");
            return Ok(None);
        };

        tracing::debug!("Worker dequeue found item");

        let id: i64 = next_item.try_get("id").map_err(|e| {
            ProviderError::permanent("fetch_work_item", format!("Failed to get id: {e}"))
        })?;
        let work_item_str: String = next_item.try_get("work_item").map_err(|e| {
            ProviderError::permanent("fetch_work_item", format!("Failed to get work_item: {e}"))
        })?;
        let current_attempt_count: i64 = next_item.try_get("attempt_count").map_err(|e| {
            ProviderError::permanent(
                "fetch_work_item",
                format!("Failed to get attempt_count: {e}"),
            )
        })?;
        let session_id: Option<String> = next_item.try_get("session_id").map_err(|e| {
            ProviderError::permanent("fetch_work_item", format!("Failed to get session_id: {e}"))
        })?;

        query(
            r"
            UPDATE worker_queue
            SET lock_token = ?1, locked_until = ?2, attempt_count = attempt_count + 1
            WHERE id = ?3
            ",
        )
        .bind(&lock_token)
        .bind(locked_until)
        .bind(id)
        .execute(&tx)
        .map_err(|e| Self::db_error("fetch_work_item", e))?;

        if let (Some(sid), Some(config)) = (&session_id, session) {
            let session_locked_until = now_ms + config.lock_timeout.as_millis() as i64;
            let upsert_result = query(
                r"
                INSERT INTO sessions (session_id, worker_id, locked_until, last_activity_at)
                VALUES (?1, ?2, ?3, ?4)
                ON CONFLICT (session_id) DO UPDATE
                SET worker_id = ?2,
                    locked_until = ?3,
                    last_activity_at = ?4
                WHERE sessions.locked_until <= ?4 OR sessions.worker_id = ?2
                ",
            )
            .bind(sid)
            .bind(&config.owner_id)
            .bind(session_locked_until)
            .bind(now_ms)
            .execute(&tx)
            .map_err(|e| Self::db_error("fetch_work_item", e))?;

            if upsert_result.rows_affected() == 0 {
                tracing::warn!(
                    target: "duroxide::providers::sqlite",
                    session_id = %sid,
                    owner_id = %config.owner_id,
                    "Session claim failed — owned by another worker, rolling back"
                );
                tx.rollback().ok();
                return Ok(None);
            }

            tracing::debug!(
                target: "duroxide::providers::sqlite",
                session_id = %sid,
                owner_id = %config.owner_id,
                "Session claimed/refreshed on fetch"
            );
        }

        let attempt_count = (current_attempt_count + 1) as u32;

        let work_item: WorkItem = serde_json::from_str(&work_item_str).map_err(|e| {
            ProviderError::permanent("fetch_work_item", format!("Deserialization error: {e}"))
        })?;

        tx.commit()
            .map_err(|e| Self::db_error("fetch_work_item", e))?;

        Ok(Some((work_item, lock_token, attempt_count)))
    }

    fn ack_work_item(
        conn: &mut Connection,
        token: &str,
        completion: Option<WorkItem>,
    ) -> Result<(), ProviderError> {
        let tx = conn
            .transaction()
            .map_err(DbError::from)
            .map_err(|e| Self::db_error("ack_work_item", e))?;

        let now_ms = Self::now_millis();
        let deleted_row: Option<(Option<String>,)> =
            query_as("DELETE FROM worker_queue WHERE lock_token = ? AND locked_until > ? RETURNING session_id")
                .bind(token)
                .bind(now_ms)
                .fetch_optional(&tx)
                .map_err(|e| Self::db_error("ack_work_item", e))?;

        let session_id = match deleted_row {
            Some((sid,)) => sid,
            None => {
                return Err(ProviderError::permanent(
                    "ack_work_item",
                    "Activity was cancelled or lock expired (worker queue row not found or lock invalid)",
                ));
            }
        };

        if let Some(ref sid) = session_id {
            query("UPDATE sessions SET last_activity_at = ?1 WHERE session_id = ?2 AND locked_until > ?1")
                .bind(now_ms)
                .bind(sid)
                .execute(&tx)
                .ok();
        }

        if let Some(completion) = completion {
            let instance = match &completion {
                WorkItem::ActivityCompleted { instance, .. } => instance,
                WorkItem::ActivityFailed { instance, .. } => instance,
                _ => {
                    return Err(ProviderError::permanent(
                        "ack_work_item",
                        "Invalid completion type for worker ack",
                    ));
                }
            };

            let work_item = serde_json::to_string(&completion).map_err(|e| {
                ProviderError::permanent("ack_work_item", format!("Serialization error: {e}"))
            })?;
            let now_ms = Self::now_millis();

            query("INSERT INTO orchestrator_queue (instance_id, work_item, visible_at) VALUES (?, ?, ?)")
                .bind(instance)
                .bind(work_item)
                .bind(now_ms)
                .execute(&tx)
                .map_err(|e| Self::db_error("ack_work_item", e))?;

            tx.commit()
                .map_err(|e| Self::db_error("ack_work_item", e))?;

            debug!(instance = %instance, "Atomically acked worker and enqueued completion");
        } else {
            tx.commit()
                .map_err(|e| Self::db_error("ack_work_item", e))?;

            debug!(
                "Acked worker item without enqueuing completion (orchestration terminal/missing)"
            );
        }

        Ok(())
    }

    fn renew_work_item_lock(
        conn: &mut Connection,
        token: &str,
        extend_for: Duration,
    ) -> Result<(), ProviderError> {
        let now_ms = Self::now_millis();
        let locked_until = Self::timestamp_after(extend_for);

        let row: Option<(Option<String>,)> = query_as(
            r"
            UPDATE worker_queue
            SET locked_until = ?1
            WHERE lock_token = ?2
              AND locked_until > ?3
            RETURNING session_id
            ",
        )
        .bind(locked_until)
        .bind(token)
        .bind(now_ms)
        .fetch_optional(&*conn)
        .map_err(|e| Self::db_error("renew_work_item_lock", e))?;

        let session_id = match row {
            Some((sid,)) => sid,
            None => {
                return Err(ProviderError::permanent(
                    "renew_work_item_lock",
                    "Lock renewal failed - activity was cancelled or lock expired",
                ));
            }
        };

        if let Some(ref sid) = session_id {
            query("UPDATE sessions SET last_activity_at = ?1 WHERE session_id = ?2 AND locked_until > ?1")
                .bind(now_ms)
                .bind(sid)
                .execute(&*conn)
                .ok();
        }

        tracing::debug!(
            target: "duroxide::providers::sqlite",
            lock_token = %token,
            extend_secs = %extend_for.as_secs(),
            "Work item lock renewed"
        );

        Ok(())
    }

    fn abandon_work_item(
        conn: &mut Connection,
        token: &str,
        delay: Option<Duration>,
        ignore_attempt: bool,
    ) -> Result<(), ProviderError> {
        let now_ms = Self::now_millis();
        let visible_at = if let Some(d) = delay {
            Self::timestamp_after(d)
        } else {
            now_ms
        };

        let statement = if ignore_attempt {
            r"
            UPDATE worker_queue
            SET lock_token = NULL, locked_until = NULL, visible_at = ?1,
                attempt_count = MAX(0, attempt_count - 1)
            WHERE lock_token = ?2
            "
        } else {
            r"
            UPDATE worker_queue
            SET lock_token = NULL, locked_until = NULL, visible_at = ?1
            WHERE lock_token = ?2
            "
        };
        let result = query(statement)
            .bind(visible_at)
            .bind(token)
            .execute(&*conn)
            .map_err(|e| Self::db_error("abandon_work_item", e))?;

        if result.rows_affected() == 0 {
            return Err(ProviderError::permanent(
                "abandon_work_item",
                "Invalid lock token or already acked",
            ));
        }

        tracing::debug!(
            target: "duroxide::providers::sqlite",
            lock_token = %token,
            delay_ms = ?delay.map(|d| d.as_millis()),
            ignore_attempt = %ignore_attempt,
            "Work item abandoned"
        );

        Ok(())
    }

    fn renew_orchestration_item_lock(
        conn: &mut Connection,
        token: &str,
        extend_for: Duration,
    ) -> Result<(), ProviderError> {
        let locked_until = Self::timestamp_after(extend_for);
        let now_ms = Self::now_millis();

        let result = query(
            r"
            UPDATE instance_locks
            SET locked_until = ?1
            WHERE lock_token = ?2
              AND locked_until > ?3
            ",
        )
        .bind(locked_until)
        .bind(token)
        .bind(now_ms)
        .execute(&*conn)
        .map_err(|e| Self::db_error("renew_orchestration_item_lock", e))?;

        if result.rows_affected() == 0 {
            return Err(ProviderError::permanent(
                "renew_orchestration_item_lock",
                "Lock token invalid, expired, or already acked",
            ));
        }

        tracing::debug!(
            target: "duroxide::providers::sqlite",
            lock_token = %token,
            extend_secs = %extend_for.as_secs(),
            "Orchestration item lock renewed"
        );

        Ok(())
    }

    fn abandon_orchestration_item(
        conn: &mut Connection,
        lock_token: &str,
        delay: Option<Duration>,
        ignore_attempt: bool,
    ) -> Result<(), ProviderError> {
        let tx = conn
            .transaction()
            .map_err(DbError::from)
            .map_err(|e| Self::db_error("abandon_orchestration_item", e))?;

        let removed = query("DELETE FROM instance_locks WHERE lock_token = ?")
            .bind(lock_token)
            .execute(&tx)
            .map_err(|e| Self::db_error("abandon_orchestration_item", e))?;
        if removed.rows_affected() == 0 {
            return Err(ProviderError::permanent(
                "abandon_orchestration_item",
                "Invalid lock token",
            ));
        }

        if ignore_attempt {
            query("UPDATE orchestrator_queue SET attempt_count = MAX(0, attempt_count - 1) WHERE lock_token = ?")
                .bind(lock_token)
                .execute(&tx)
                .map_err(|e| Self::db_error("abandon_orchestration_item", e))?;
        }

        if let Some(delay) = delay {
            let visible_at = Self::timestamp_after(delay);
            query("UPDATE orchestrator_queue SET visible_at = ? WHERE lock_token = ?")
                .bind(visible_at)
                .bind(lock_token)
                .execute(&tx)
                .map_err(|e| Self::db_error("abandon_orchestration_item", e))?;
        }

        tx.commit()
            .map_err(|e| Self::db_error("abandon_orchestration_item", e))?;

        Ok(())
    }

    fn renew_session_lock(
        conn: &mut Connection,
        owner_ids: &[&str],
        extend_for: Duration,
        idle_timeout: Duration,
    ) -> Result<usize, ProviderError> {
        if owner_ids.is_empty() {
            return Ok(0);
        }

        let now_ms = Self::now_millis();
        let locked_until = now_ms + extend_for.as_millis() as i64;
        let idle_cutoff = now_ms - idle_timeout.as_millis() as i64;

        let placeholders: Vec<String> = (0..owner_ids.len())
            .map(|i| format!("?{}", i + 3))
            .collect();
        let sql = format!(
            "UPDATE sessions SET locked_until = ?1 \
             WHERE worker_id IN ({}) \
             AND locked_until > ?2 \
             AND last_activity_at > ?{}",
            placeholders.join(", "),
            owner_ids.len() + 3,
        );

        let mut statement = query(&sql).bind(locked_until).bind(now_ms);
        for owner_id in owner_ids {
            statement = statement.bind(owner_id);
        }
        statement = statement.bind(idle_cutoff);

        let result = statement
            .execute(&*conn)
            .map_err(|e| Self::db_error("renew_session_lock", e))?;

        let count = result.rows_affected() as usize;
        tracing::debug!(
            target: "duroxide::providers::sqlite",
            owner_count = %owner_ids.len(),
            sessions_renewed = %count,
            "Session locks renewed"
        );
        Ok(count)
    }

    fn cleanup_orphaned_sessions(
        conn: &mut Connection,
        _idle_timeout: Duration,
    ) -> Result<usize, ProviderError> {
        let now_ms = Self::now_millis();

        let result = query(
            r"
            DELETE FROM sessions
            WHERE locked_until < ?1
              AND NOT EXISTS (
                  SELECT 1 FROM worker_queue WHERE worker_queue.session_id = sessions.session_id
              )
            ",
        )
        .bind(now_ms)
        .execute(&*conn)
        .map_err(|e| Self::db_error("cleanup_orphaned_sessions", e))?;

        let count = result.rows_affected() as usize;
        tracing::debug!(
            target: "duroxide::providers::sqlite",
            sessions_cleaned = %count,
            "Orphaned sessions cleaned up"
        );
        Ok(count)
    }

    fn get_custom_status(
        conn: &mut Connection,
        instance: &str,
        last_seen_version: u64,
    ) -> Result<Option<(Option<String>, u64)>, ProviderError> {
        let row = query(
            r"
            SELECT custom_status, custom_status_version
            FROM instances
            WHERE instance_id = ? AND custom_status_version > ?
            ",
        )
        .bind(instance)
        .bind(last_seen_version as i64)
        .fetch_optional(&*conn)
        .map_err(|e| Self::db_error("get_custom_status", e))?;

        match row {
            Some(row) => {
                let custom_status: Option<String> = row.try_get("custom_status").ok().flatten();
                let version: i64 = row.try_get("custom_status_version").unwrap_or(0);
                Ok(Some((custom_status, version as u64)))
            }
            None => Ok(None),
        }
    }

    fn get_kv_value(
        conn: &mut Connection,
        instance: &str,
        key: &str,
    ) -> Result<Option<String>, ProviderError> {
        let delta_row = query("SELECT value FROM kv_delta WHERE instance_id = ? AND key = ?")
            .bind(instance)
            .bind(key)
            .fetch_optional(&*conn)
            .map_err(|e| Self::db_error("get_kv_value", e))?;

        if let Some(r) = delta_row {
            let value: Option<String> = r
                .try_get("value")
                .map_err(|e| Self::db_error("get_kv_value", e))?;
            return Ok(value);
        }

        let row = query("SELECT value FROM kv_store WHERE instance_id = ? AND key = ?")
            .bind(instance)
            .bind(key)
            .fetch_optional(&*conn)
            .map_err(|e| Self::db_error("get_kv_value", e))?;

        Ok(match row {
            Some(r) => Some(
                r.try_get("value")
                    .map_err(|e| Self::db_error("get_kv_value", e))?,
            ),
            None => None,
        })
    }

    fn get_kv_all_values(
        conn: &mut Connection,
        instance: &str,
    ) -> Result<std::collections::HashMap<String, String>, ProviderError> {
        let store_rows = query("SELECT key, value FROM kv_store WHERE instance_id = ?")
            .bind(instance)
            .fetch_all(&*conn)
            .map_err(|e| Self::db_error("get_kv_all_values", e))?;

        let mut map = std::collections::HashMap::new();
        for row in store_rows {
            let k: String = row
                .try_get("key")
                .map_err(|e| Self::db_error("get_kv_all_values", e))?;
            let v: String = row
                .try_get("value")
                .map_err(|e| Self::db_error("get_kv_all_values", e))?;
            map.insert(k, v);
        }

        let delta_rows = query("SELECT key, value FROM kv_delta WHERE instance_id = ?")
            .bind(instance)
            .fetch_all(&*conn)
            .map_err(|e| Self::db_error("get_kv_all_values", e))?;

        for row in delta_rows {
            let k: String = row
                .try_get("key")
                .map_err(|e| Self::db_error("get_kv_all_values", e))?;
            let v: Option<String> = row
                .try_get("value")
                .map_err(|e| Self::db_error("get_kv_all_values", e))?;
            match v {
                Some(value) => {
                    map.insert(k, value);
                }
                None => {
                    map.remove(&k);
                }
            }
        }
        Ok(map)
    }

    fn get_instance_stats(
        conn: &mut Connection,
        instance: &str,
    ) -> Result<Option<duroxide::SystemStats>, ProviderError> {
        let exec_row = query("SELECT current_execution_id FROM instances WHERE instance_id = ?")
            .bind(instance)
            .fetch_optional(&*conn)
            .map_err(|e| Self::db_error("get_instance_stats", e))?;

        let exec_id: i64 = match exec_row {
            Some(row) => row
                .try_get("current_execution_id")
                .map_err(|e| Self::db_error("get_instance_stats", e))?,
            None => return Ok(None),
        };

        let history_row = query(
            "SELECT COUNT(*) as cnt, COALESCE(SUM(LENGTH(event_data)), 0) as size_bytes \
             FROM history WHERE instance_id = ? AND execution_id = ?",
        )
        .bind(instance)
        .bind(exec_id)
        .fetch_one(&*conn)
        .map_err(|e| Self::db_error("get_instance_stats", e))?;

        let history_event_count: i64 = history_row
            .try_get("cnt")
            .map_err(|e| Self::db_error("get_instance_stats", e))?;
        let history_size_bytes: i64 = history_row
            .try_get("size_bytes")
            .map_err(|e| Self::db_error("get_instance_stats", e))?;

        let kv_row = query(
            "SELECT COUNT(*) as cnt, COALESCE(SUM(LENGTH(value)), 0) as size_bytes \
             FROM ( \
                 SELECT COALESCE(d.key, s.key) AS key, \
                        CASE WHEN d.key IS NOT NULL THEN d.value ELSE s.value END AS value \
                 FROM kv_store s \
                 LEFT JOIN kv_delta d ON s.instance_id = d.instance_id AND s.key = d.key \
                 WHERE s.instance_id = ? \
                 UNION \
                 SELECT d.key, d.value \
                 FROM kv_delta d \
                 LEFT JOIN kv_store s ON d.instance_id = s.instance_id AND d.key = s.key \
                 WHERE d.instance_id = ? AND s.key IS NULL \
             ) merged WHERE value IS NOT NULL",
        )
        .bind(instance)
        .bind(instance)
        .fetch_one(&*conn)
        .map_err(|e| Self::db_error("get_instance_stats", e))?;

        let kv_user_key_count: i64 = kv_row
            .try_get("cnt")
            .map_err(|e| Self::db_error("get_instance_stats", e))?;
        let kv_total_value_bytes: i64 = kv_row
            .try_get("size_bytes")
            .map_err(|e| Self::db_error("get_instance_stats", e))?;

        let carry_forward_row = query(
            "SELECT event_data FROM history \
             WHERE instance_id = ? AND execution_id = ? AND event_id = 1",
        )
        .bind(instance)
        .bind(exec_id)
        .fetch_optional(&*conn)
        .map_err(|e| Self::db_error("get_instance_stats", e))?;

        let queue_pending_count = match carry_forward_row {
            Some(row) => {
                let data: String = row
                    .try_get("event_data")
                    .map_err(|e| Self::db_error("get_instance_stats", e))?;
                let event: duroxide::Event = serde_json::from_str(&data).map_err(|e| {
                    ProviderError::permanent(
                        "get_instance_stats",
                        format!("Failed to deserialize OrchestrationStarted event: {e}"),
                    )
                })?;
                match event.kind {
                    duroxide::EventKind::OrchestrationStarted {
                        carry_forward_events: Some(ref events),
                        ..
                    } => events.len() as u64,
                    _ => 0,
                }
            }
            None => 0,
        };

        Ok(Some(duroxide::SystemStats {
            history_event_count: history_event_count as u64,
            history_size_bytes: history_size_bytes as u64,
            queue_pending_count,
            kv_user_key_count: kv_user_key_count as u64,
            kv_total_value_bytes: kv_total_value_bytes as u64,
        }))
    }

    fn list_instances(conn: &mut Connection) -> Result<Vec<String>, ProviderError> {
        let rows = query("SELECT instance_id FROM instances ORDER BY created_at DESC")
            .fetch_all(&*conn)
            .map_err(|e| Self::db_error("latest_execution_id", e))?;

        let instances: Vec<String> = rows
            .into_iter()
            .map(|row| row.try_get("instance_id").unwrap_or_default())
            .collect();

        Ok(instances)
    }

    fn list_instances_by_status(
        conn: &mut Connection,
        status: &str,
    ) -> Result<Vec<String>, ProviderError> {
        let rows = query(
            r"
            SELECT i.instance_id 
            FROM instances i
            JOIN executions e ON i.instance_id = e.instance_id AND i.current_execution_id = e.execution_id
            WHERE e.status = ?
            ORDER BY i.created_at DESC
            ",
        )
        .bind(status)
        .fetch_all(&*conn)
        .map_err(|e| Self::db_error("list_instances_by_status", e))?;

        let instances: Vec<String> = rows
            .into_iter()
            .map(|row| row.try_get("instance_id").unwrap_or_default())
            .collect();

        Ok(instances)
    }

    fn list_executions(conn: &mut Connection, instance: &str) -> Result<Vec<u64>, ProviderError> {
        let rows = query(
            "SELECT execution_id FROM executions WHERE instance_id = ? ORDER BY execution_id",
        )
        .bind(instance)
        .fetch_all(&*conn)
        .map_err(|e| Self::db_error("list_executions", e))?;

        let executions: Vec<u64> = rows
            .into_iter()
            .map(|row| row.try_get::<i64, _>("execution_id").unwrap_or(0) as u64)
            .collect();

        Ok(executions)
    }

    fn read_history_with_execution_id(
        conn: &mut Connection,
        instance: &str,
        execution_id: u64,
    ) -> Result<Vec<Event>, ProviderError> {
        let rows = query(
            r"
            SELECT event_data 
            FROM history 
            WHERE instance_id = ? AND execution_id = ? 
            ORDER BY event_id
            ",
        )
        .bind(instance)
        .bind(execution_id as i64)
        .fetch_all(&*conn)
        .map_err(|e| Self::db_error("read_history_with_execution_id", e))?;

        let mut events = Vec::new();
        for row in rows {
            let event_data: String = row
                .try_get("event_data")
                .map_err(|e| Self::db_error("read_history_with_execution_id", e))?;
            let event: Event = serde_json::from_str(&event_data).map_err(|e| {
                ProviderError::permanent(
                    "read_history_with_execution_id",
                    format!("Failed to deserialize event: {e}"),
                )
            })?;
            events.push(event);
        }

        Ok(events)
    }

    fn read_history(conn: &mut Connection, instance: &str) -> Result<Vec<Event>, ProviderError> {
        let execution_id = Self::latest_execution_id(conn, instance)?;
        Self::read_history_with_execution_id(conn, instance, execution_id)
    }

    fn latest_execution_id(conn: &mut Connection, instance: &str) -> Result<u64, ProviderError> {
        let row = query(
            "SELECT COALESCE(MAX(execution_id), 1) as max_execution_id FROM executions WHERE instance_id = ?",
        )
        .bind(instance)
        .fetch_optional(&*conn)
        .map_err(|e| Self::db_error("latest_execution_id", e))?;

        match row {
            Some(row) => {
                let max_id: i64 = row.try_get("max_execution_id").unwrap_or(1);
                Ok(max_id as u64)
            }
            None => Ok(1),
        }
    }

    fn get_instance_info(
        conn: &mut Connection,
        instance: &str,
    ) -> Result<InstanceInfo, ProviderError> {
        let row = query(
            r"
            SELECT
                i.instance_id,
                i.orchestration_name,
                i.orchestration_version,
                i.current_execution_id,
                i.created_at,
                i.updated_at,
                i.parent_instance_id,
                e.status,
                e.output
            FROM instances i
            LEFT JOIN executions e ON i.instance_id = e.instance_id AND i.current_execution_id = e.execution_id
            WHERE i.instance_id = ?
            ",
        )
        .bind(instance)
        .fetch_optional(&*conn)
        .map_err(|e| Self::db_error("get_instance_info", e))?;

        match row {
            Some(row) => {
                let instance_id: String = row
                    .try_get("instance_id")
                    .map_err(|e| Self::db_error("get_instance_info", e))?;
                let orchestration_name: String = row
                    .try_get("orchestration_name")
                    .map_err(|e| Self::db_error("get_instance_info", e))?;
                let orchestration_version: Option<String> =
                    row.try_get("orchestration_version").ok();
                let orchestration_version =
                    orchestration_version.unwrap_or_else(|| "unknown".to_string());
                let current_execution_id: i64 = row.try_get("current_execution_id").unwrap_or(1);
                let created_at: i64 = row.try_get("created_at").unwrap_or(0);
                let updated_at: i64 = row.try_get("updated_at").unwrap_or(0);
                let status: String = row
                    .try_get("status")
                    .unwrap_or_else(|_| "Unknown".to_string());
                let output: Option<String> = row.try_get("output").ok();
                let parent_instance_id: Option<String> =
                    row.try_get("parent_instance_id").ok().flatten();

                Ok(InstanceInfo {
                    instance_id,
                    orchestration_name,
                    orchestration_version,
                    current_execution_id: current_execution_id as u64,
                    status,
                    output,
                    created_at: created_at as u64,
                    updated_at: updated_at as u64,
                    parent_instance_id,
                })
            }
            None => Err(ProviderError::permanent(
                "get_instance_info",
                format!("Instance {instance} not found"),
            )),
        }
    }

    fn get_execution_info(
        conn: &mut Connection,
        instance: &str,
        execution_id: u64,
    ) -> Result<ExecutionInfo, ProviderError> {
        let row = query(
            r"
            SELECT 
                e.execution_id,
                e.status,
                e.output,
                e.started_at,
                e.completed_at,
                COUNT(h.event_id) as event_count
            FROM executions e
            LEFT JOIN history h ON e.instance_id = h.instance_id AND e.execution_id = h.execution_id
            WHERE e.instance_id = ? AND e.execution_id = ?
            GROUP BY e.execution_id
            ",
        )
        .bind(instance)
        .bind(execution_id as i64)
        .fetch_optional(&*conn)
        .map_err(|e| Self::db_error("get_execution_info", e))?;

        match row {
            Some(row) => {
                let execution_id: i64 = row
                    .try_get("execution_id")
                    .map_err(|e| Self::db_error("get_execution_info", e))?;
                let status: String = row
                    .try_get("status")
                    .map_err(|e| Self::db_error("get_execution_info", e))?;
                let output: Option<String> = row.try_get("output").ok();
                let started_at: i64 = row.try_get("started_at").unwrap_or(0);
                let completed_at: Option<i64> = row.try_get("completed_at").ok();
                let event_count: i64 = row.try_get("event_count").unwrap_or(0);

                Ok(ExecutionInfo {
                    execution_id: execution_id as u64,
                    status,
                    output,
                    started_at: started_at as u64,
                    completed_at: completed_at.map(|t| t as u64),
                    event_count: event_count as usize,
                })
            }
            None => Err(ProviderError::permanent(
                "get_execution_info",
                format!("Execution {execution_id} not found for instance {instance}"),
            )),
        }
    }

    fn get_system_metrics(conn: &mut Connection) -> Result<SystemMetrics, ProviderError> {
        let row = query(
            r"
            SELECT 
                COUNT(*) as total_instances,
                SUM(CASE WHEN e.status = 'Running' THEN 1 ELSE 0 END) as running_instances,
                SUM(CASE WHEN e.status = 'Completed' THEN 1 ELSE 0 END) as completed_instances,
                SUM(CASE WHEN e.status = 'Failed' THEN 1 ELSE 0 END) as failed_instances,
                SUM(CASE WHEN e.status = 'ContinuedAsNew' THEN 1 ELSE 0 END) as continued_as_new_instances
            FROM instances i
            LEFT JOIN executions e ON i.instance_id = e.instance_id AND i.current_execution_id = e.execution_id
            ",
        )
        .fetch_optional(&*conn)
        .map_err(|e| Self::db_error("get_system_metrics", e))?;

        match row {
            Some(row) => {
                let total_instances: i64 = row.try_get("total_instances").unwrap_or(0);
                let running_instances: i64 = row.try_get("running_instances").unwrap_or(0);
                let completed_instances: i64 = row.try_get("completed_instances").unwrap_or(0);
                let failed_instances: i64 = row.try_get("failed_instances").unwrap_or(0);
                let _: i64 = row.try_get("continued_as_new_instances").unwrap_or(0);

                let total_executions_row =
                    query("SELECT COUNT(*) as total_executions FROM executions")
                        .fetch_optional(&*conn)
                        .map_err(|e| Self::db_error("get_system_metrics", e))?;
                let total_executions: i64 = total_executions_row
                    .and_then(|row| row.try_get("total_executions").ok())
                    .unwrap_or(0);

                let total_events_row = query("SELECT COUNT(*) as total_events FROM history")
                    .fetch_optional(&*conn)
                    .map_err(|e| Self::db_error("get_system_metrics", e))?;
                let total_events: i64 = total_events_row
                    .and_then(|row| row.try_get("total_events").ok())
                    .unwrap_or(0);

                Ok(SystemMetrics {
                    total_instances: total_instances as u64,
                    total_executions: total_executions as u64,
                    running_instances: running_instances as u64,
                    completed_instances: completed_instances as u64,
                    failed_instances: failed_instances as u64,
                    total_events: total_events as u64,
                })
            }
            None => Ok(SystemMetrics::default()),
        }
    }

    fn get_queue_depths(conn: &mut Connection) -> Result<QueueDepths, ProviderError> {
        let orchestrator_row =
            query("SELECT COUNT(*) as count FROM orchestrator_queue WHERE lock_token IS NULL")
                .fetch_optional(&*conn)
                .map_err(|e| Self::db_error("get_queue_depths", e))?;
        let orchestrator_queue: usize = orchestrator_row
            .and_then(|row| row.try_get("count").ok())
            .unwrap_or(0) as usize;

        let worker_row =
            query("SELECT COUNT(*) as count FROM worker_queue WHERE lock_token IS NULL")
                .fetch_optional(&*conn)
                .map_err(|e| Self::db_error("get_queue_depths", e))?;
        let worker_queue: usize = worker_row
            .and_then(|row| row.try_get("count").ok())
            .unwrap_or(0) as usize;

        Ok(QueueDepths {
            orchestrator_queue,
            worker_queue,
            timer_queue: 0,
        })
    }

    fn list_children(
        conn: &mut Connection,
        instance_id: &str,
    ) -> Result<Vec<String>, ProviderError> {
        let rows = query("SELECT instance_id FROM instances WHERE parent_instance_id = ?")
            .bind(instance_id)
            .fetch_all(&*conn)
            .map_err(|e| Self::db_error("list_children", e))?;

        let children: Vec<String> = rows
            .into_iter()
            .filter_map(|row| row.try_get("instance_id").ok())
            .collect();

        Ok(children)
    }

    fn get_parent_id(
        conn: &mut Connection,
        instance_id: &str,
    ) -> Result<Option<String>, ProviderError> {
        let row = query("SELECT parent_instance_id FROM instances WHERE instance_id = ?")
            .bind(instance_id)
            .fetch_optional(&*conn)
            .map_err(|e| Self::db_error("get_parent_id", e))?;

        match row {
            Some(r) => Ok(r.try_get("parent_instance_id").ok().flatten()),
            None => Err(ProviderError::permanent(
                "get_parent_id",
                format!("Instance {instance_id} not found"),
            )),
        }
    }

    fn delete_instances_atomic(
        conn: &mut Connection,
        ids: &[String],
        force: bool,
    ) -> Result<DeleteInstanceResult, ProviderError> {
        if ids.is_empty() {
            return Ok(DeleteInstanceResult::default());
        }

        let placeholders: String = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");

        if !force {
            let check_sql = format!(
                r"
                SELECT i.instance_id, e.status
                FROM instances i
                LEFT JOIN executions e ON i.instance_id = e.instance_id AND i.current_execution_id = e.execution_id
                WHERE i.instance_id IN ({placeholders})
                "
            );

            let mut statement = query(&check_sql);
            for id in ids {
                statement = statement.bind(id);
            }

            let rows = statement
                .fetch_all(&*conn)
                .map_err(|e| Self::db_error("delete_instances_atomic", e))?;

            for row in rows {
                let status: Option<String> = row.try_get("status").ok();
                if status.as_deref() == Some("Running") {
                    let instance_id: String = row.try_get("instance_id").unwrap_or_default();
                    return Err(ProviderError::permanent(
                        "delete_instances_atomic",
                        format!(
                            "Instance {instance_id} is still running. Use force=true to delete anyway, or cancel first."
                        ),
                    ));
                }
            }
        }

        let tx = Self::begin_write_transaction(conn, "delete_instances_atomic")?;

        let orphan_check_sql = format!(
            r"
            SELECT instance_id, parent_instance_id FROM instances
            WHERE parent_instance_id IN ({placeholders})
              AND instance_id NOT IN ({placeholders})
            LIMIT 1
            "
        );
        let mut orphan_query = query(&orphan_check_sql);
        for id in ids {
            orphan_query = orphan_query.bind(id);
        }
        for id in ids {
            orphan_query = orphan_query.bind(id);
        }
        if let Some(orphan_row) = orphan_query
            .fetch_optional(&tx)
            .map_err(|e| Self::db_error("delete_instances_atomic", e))?
        {
            let orphan_id: String = orphan_row.try_get("instance_id").unwrap_or_default();
            let parent_id: String = orphan_row.try_get("parent_instance_id").unwrap_or_default();
            return Err(ProviderError::permanent(
                "delete_instances_atomic",
                format!(
                    "Cannot delete: instance {parent_id} has child {orphan_id} that was created after tree traversal. \
                     Re-fetch the tree and retry."
                ),
            ));
        }

        let mut result = DeleteInstanceResult::default();

        let count_history_sql =
            format!("SELECT COUNT(*) as count FROM history WHERE instance_id IN ({placeholders})");
        let mut count_query = query(&count_history_sql);
        for id in ids {
            count_query = count_query.bind(id);
        }
        let history_count: i64 = count_query
            .fetch_one(&tx)
            .map_err(|e| Self::db_error("delete_instances_atomic", e))?
            .try_get("count")
            .unwrap_or(0);
        result.events_deleted = history_count as u64;

        let count_exec_sql = format!(
            "SELECT COUNT(*) as count FROM executions WHERE instance_id IN ({placeholders})"
        );
        let mut count_query = query(&count_exec_sql);
        for id in ids {
            count_query = count_query.bind(id);
        }
        let exec_count: i64 = count_query
            .fetch_one(&tx)
            .map_err(|e| Self::db_error("delete_instances_atomic", e))?
            .try_get("count")
            .unwrap_or(0);
        result.executions_deleted = exec_count as u64;

        let count_orch_q_sql = format!(
            "SELECT COUNT(*) as count FROM orchestrator_queue WHERE instance_id IN ({placeholders})"
        );
        let mut count_query = query(&count_orch_q_sql);
        for id in ids {
            count_query = count_query.bind(id);
        }
        let orch_q_count: i64 = count_query
            .fetch_one(&tx)
            .map_err(|e| Self::db_error("delete_instances_atomic", e))?
            .try_get("count")
            .unwrap_or(0);

        let count_worker_q_sql = format!(
            "SELECT COUNT(*) as count FROM worker_queue WHERE instance_id IN ({placeholders})"
        );
        let mut count_query = query(&count_worker_q_sql);
        for id in ids {
            count_query = count_query.bind(id);
        }
        let worker_q_count: i64 = count_query
            .fetch_one(&tx)
            .map_err(|e| Self::db_error("delete_instances_atomic", e))?
            .try_get("count")
            .unwrap_or(0);

        result.queue_messages_deleted = (orch_q_count + worker_q_count) as u64;

        let del_history_sql = format!("DELETE FROM history WHERE instance_id IN ({placeholders})");
        let mut del_query = query(&del_history_sql);
        for id in ids {
            del_query = del_query.bind(id);
        }
        del_query
            .execute(&tx)
            .map_err(|e| Self::db_error("delete_instances_atomic", e))?;

        let del_exec_sql = format!("DELETE FROM executions WHERE instance_id IN ({placeholders})");
        let mut del_query = query(&del_exec_sql);
        for id in ids {
            del_query = del_query.bind(id);
        }
        del_query
            .execute(&tx)
            .map_err(|e| Self::db_error("delete_instances_atomic", e))?;

        let del_orch_q_sql =
            format!("DELETE FROM orchestrator_queue WHERE instance_id IN ({placeholders})");
        let mut del_query = query(&del_orch_q_sql);
        for id in ids {
            del_query = del_query.bind(id);
        }
        del_query
            .execute(&tx)
            .map_err(|e| Self::db_error("delete_instances_atomic", e))?;

        let del_worker_q_sql =
            format!("DELETE FROM worker_queue WHERE instance_id IN ({placeholders})");
        let mut del_query = query(&del_worker_q_sql);
        for id in ids {
            del_query = del_query.bind(id);
        }
        del_query
            .execute(&tx)
            .map_err(|e| Self::db_error("delete_instances_atomic", e))?;

        let del_locks_sql =
            format!("DELETE FROM instance_locks WHERE instance_id IN ({placeholders})");
        let mut del_query = query(&del_locks_sql);
        for id in ids {
            del_query = del_query.bind(id);
        }
        del_query
            .execute(&tx)
            .map_err(|e| Self::db_error("delete_instances_atomic", e))?;

        let del_kv_sql = format!("DELETE FROM kv_store WHERE instance_id IN ({placeholders})");
        let mut del_query = query(&del_kv_sql);
        for id in ids {
            del_query = del_query.bind(id);
        }
        del_query
            .execute(&tx)
            .map_err(|e| Self::db_error("delete_instances_atomic", e))?;

        let del_kv_delta_sql =
            format!("DELETE FROM kv_delta WHERE instance_id IN ({placeholders})");
        let mut del_query = query(&del_kv_delta_sql);
        for id in ids {
            del_query = del_query.bind(id);
        }
        del_query
            .execute(&tx)
            .map_err(|e| Self::db_error("delete_instances_atomic", e))?;

        let del_instances_sql =
            format!("DELETE FROM instances WHERE instance_id IN ({placeholders})");
        let mut del_query = query(&del_instances_sql);
        for id in ids {
            del_query = del_query.bind(id);
        }
        del_query
            .execute(&tx)
            .map_err(|e| Self::db_error("delete_instances_atomic", e))?;

        tx.commit()
            .map_err(|e| Self::db_error("delete_instances_atomic", e))?;

        result.instances_deleted = ids.len() as u64;
        Ok(result)
    }

    fn delete_instance_bulk(
        conn: &mut Connection,
        filter: InstanceFilter,
    ) -> Result<DeleteInstanceResult, ProviderError> {
        let mut sql = String::from(
            r"
            SELECT i.instance_id
            FROM instances i
            LEFT JOIN executions e ON i.instance_id = e.instance_id AND i.current_execution_id = e.execution_id
            WHERE i.parent_instance_id IS NULL
              AND e.status IN ('Completed', 'Failed', 'ContinuedAsNew')
            ",
        );

        if let Some(ref ids) = filter.instance_ids {
            if ids.is_empty() {
                return Ok(DeleteInstanceResult::default());
            }
            let placeholders: Vec<&str> = ids.iter().map(|_| "?").collect();
            sql.push_str(&format!(
                " AND i.instance_id IN ({})",
                placeholders.join(",")
            ));
        }

        if filter.completed_before.is_some() {
            sql.push_str(" AND e.completed_at < ?");
        }

        let limit = filter.limit.unwrap_or(DEFAULT_BULK_OPERATION_LIMIT);
        sql.push_str(&format!(" LIMIT {limit}"));

        let mut statement = query(&sql);
        if let Some(ref ids) = filter.instance_ids {
            for id in ids {
                statement = statement.bind(id);
            }
        }
        if let Some(completed_before) = filter.completed_before {
            statement = statement.bind(completed_before as i64);
        }

        let rows = statement
            .fetch_all(&*conn)
            .map_err(|e| Self::db_error("delete_instance_bulk", e))?;

        let instance_ids: Vec<String> = rows
            .iter()
            .filter_map(|row| row.try_get("instance_id").ok())
            .collect();

        if instance_ids.is_empty() {
            return Ok(DeleteInstanceResult::default());
        }

        let mut result = DeleteInstanceResult::default();

        for instance_id in &instance_ids {
            let tree = Self::get_instance_tree(conn, instance_id)?;

            let tree_size = tree.all_ids.len() as u64;

            let delete_result = Self::delete_instances_atomic(conn, &tree.all_ids, true)?;
            result.executions_deleted += delete_result.executions_deleted;
            result.events_deleted += delete_result.events_deleted;
            result.queue_messages_deleted += delete_result.queue_messages_deleted;
            result.instances_deleted += tree_size;
        }

        Ok(result)
    }

    fn prune_executions(
        conn: &mut Connection,
        instance_id: &str,
        options: PruneOptions,
    ) -> Result<PruneResult, ProviderError> {
        let current_exec_row =
            query("SELECT current_execution_id FROM instances WHERE instance_id = ?")
                .bind(instance_id)
                .fetch_optional(&*conn)
                .map_err(|e| Self::db_error("prune_executions", e))?;

        let current_execution_id: i64 = match current_exec_row {
            Some(row) => row.try_get("current_execution_id").unwrap_or(1),
            None => {
                return Err(ProviderError::permanent(
                    "prune_executions",
                    format!("Instance {instance_id} not found"),
                ));
            }
        };

        let mut conditions = vec![
            "instance_id = ?".to_string(),
            "execution_id != ?".to_string(),
            "status != 'Running'".to_string(),
        ];

        if let Some(keep_last) = options.keep_last {
            conditions.push(format!(
                "execution_id NOT IN (SELECT execution_id FROM executions WHERE instance_id = ? ORDER BY execution_id DESC LIMIT {keep_last})"
            ));
        }

        if options.completed_before.is_some() {
            conditions.push("completed_at < ?".to_string());
        }

        let sql = format!(
            "SELECT execution_id FROM executions WHERE {}",
            conditions.join(" AND ")
        );

        let mut statement = query(&sql);
        statement = statement.bind(instance_id);
        statement = statement.bind(current_execution_id);
        if options.keep_last.is_some() {
            statement = statement.bind(instance_id);
        }
        if let Some(completed_before) = options.completed_before {
            statement = statement.bind(completed_before as i64);
        }

        let rows = statement
            .fetch_all(&*conn)
            .map_err(|e| Self::db_error("prune_executions", e))?;

        let execution_ids: Vec<i64> = rows
            .iter()
            .filter_map(|row| row.try_get("execution_id").ok())
            .collect();

        if execution_ids.is_empty() {
            return Ok(PruneResult {
                instances_processed: 1,
                ..Default::default()
            });
        }

        let tx = Self::begin_write_transaction(conn, "prune_executions")?;

        let mut result = PruneResult {
            instances_processed: 1,
            ..Default::default()
        };

        for exec_id in &execution_ids {
            let history_count: i64 = query(
                "SELECT COUNT(*) as count FROM history WHERE instance_id = ? AND execution_id = ?",
            )
            .bind(instance_id)
            .bind(exec_id)
            .fetch_one(&tx)
            .map_err(|e| Self::db_error("prune_executions", e))?
            .try_get("count")
            .unwrap_or(0);

            query("DELETE FROM history WHERE instance_id = ? AND execution_id = ?")
                .bind(instance_id)
                .bind(exec_id)
                .execute(&tx)
                .map_err(|e| Self::db_error("prune_executions", e))?;

            query("DELETE FROM executions WHERE instance_id = ? AND execution_id = ?")
                .bind(instance_id)
                .bind(exec_id)
                .execute(&tx)
                .map_err(|e| Self::db_error("prune_executions", e))?;

            result.executions_deleted += 1;
            result.events_deleted += history_count as u64;
        }

        tx.commit()
            .map_err(|e| Self::db_error("prune_executions", e))?;

        Ok(result)
    }

    fn prune_executions_bulk(
        conn: &mut Connection,
        filter: InstanceFilter,
        options: PruneOptions,
    ) -> Result<PruneResult, ProviderError> {
        let mut sql = String::from(
            r"
            SELECT i.instance_id
            FROM instances i
            LEFT JOIN executions e ON i.instance_id = e.instance_id AND i.current_execution_id = e.execution_id
            WHERE 1=1
            ",
        );

        if let Some(ref ids) = filter.instance_ids {
            if ids.is_empty() {
                return Ok(PruneResult::default());
            }
            let placeholders: Vec<&str> = ids.iter().map(|_| "?").collect();
            sql.push_str(&format!(
                " AND i.instance_id IN ({})",
                placeholders.join(",")
            ));
        }

        if filter.completed_before.is_some() {
            sql.push_str(" AND e.completed_at < ?");
        }

        let limit = filter.limit.unwrap_or(1000);
        sql.push_str(&format!(" LIMIT {limit}"));

        let mut statement = query(&sql);
        if let Some(ref ids) = filter.instance_ids {
            for id in ids {
                statement = statement.bind(id);
            }
        }
        if let Some(completed_before) = filter.completed_before {
            statement = statement.bind(completed_before as i64);
        }

        let rows = statement
            .fetch_all(&*conn)
            .map_err(|e| Self::db_error("prune_executions_bulk", e))?;

        let instance_ids: Vec<String> = rows
            .iter()
            .filter_map(|row| row.try_get("instance_id").ok())
            .collect();

        let mut result = PruneResult::default();

        for instance_id in &instance_ids {
            let single_result = Self::prune_executions(conn, instance_id, options.clone())?;
            result.instances_processed += single_result.instances_processed;
            result.executions_deleted += single_result.executions_deleted;
            result.events_deleted += single_result.events_deleted;
        }

        Ok(result)
    }
}

#[async_trait::async_trait]
impl Provider for RusqliteProvider {
    fn name(&self) -> &'static str {
        "sqlite"
    }

    fn version(&self) -> &'static str {
        "0.2.1"
    }

    fn as_management_capability(&self) -> Option<&dyn ProviderAdmin> {
        Some(self)
    }

    async fn fetch_orchestration_item(
        &self,
        lock_timeout: Duration,
        _poll_timeout: Duration,
        filter: Option<&DispatcherCapabilityFilter>,
    ) -> Result<Option<(OrchestrationItem, String, u32)>, ProviderError> {
        let filter = filter.cloned();
        self.blocking("fetch_orchestration_item", move |conn| {
            SqliteOps::fetch_orchestration_item(conn, lock_timeout, _poll_timeout, filter.as_ref())
        })
        .await
    }

    async fn ack_orchestration_item(
        &self,
        lock_token: &str,
        execution_id: u64,
        history_delta: Vec<Event>,
        worker_items: Vec<WorkItem>,
        orchestrator_items: Vec<WorkItem>,
        metadata: duroxide::providers::ExecutionMetadata,
        cancelled_activities: Vec<ScheduledActivityIdentifier>,
    ) -> Result<(), ProviderError> {
        let lock_token = lock_token.to_owned();
        self.blocking("ack_orchestration_item", move |conn| {
            SqliteOps::ack_orchestration_item(
                conn,
                &lock_token,
                execution_id,
                history_delta,
                worker_items,
                orchestrator_items,
                metadata,
                cancelled_activities,
            )
        })
        .await
    }

    async fn read(&self, instance: &str) -> Result<Vec<Event>, ProviderError> {
        let instance = instance.to_owned();
        self.blocking("read", move |conn| SqliteOps::read(conn, &instance))
            .await
    }

    async fn read_with_execution(
        &self,
        instance: &str,
        execution_id: u64,
    ) -> Result<Vec<Event>, ProviderError> {
        let instance = instance.to_owned();
        self.blocking("read_with_execution", move |conn| {
            SqliteOps::read_with_execution(conn, &instance, execution_id)
        })
        .await
    }

    async fn append_with_execution(
        &self,
        instance: &str,
        execution_id: u64,
        new_events: Vec<Event>,
    ) -> Result<(), ProviderError> {
        let instance = instance.to_owned();
        self.blocking("append_with_execution", move |conn| {
            SqliteOps::append_with_execution(conn, &instance, execution_id, new_events)
        })
        .await
    }

    async fn enqueue_for_orchestrator(
        &self,
        item: WorkItem,
        delay: Option<Duration>,
    ) -> Result<(), ProviderError> {
        self.blocking("enqueue_for_orchestrator", move |conn| {
            SqliteOps::enqueue_for_orchestrator(conn, item, delay)
        })
        .await
    }

    async fn enqueue_for_worker(&self, item: WorkItem) -> Result<(), ProviderError> {
        self.blocking("enqueue_for_worker", move |conn| {
            SqliteOps::enqueue_for_worker(conn, item)
        })
        .await
    }

    async fn fetch_work_item(
        &self,
        lock_timeout: Duration,
        _poll_timeout: Duration,
        session: Option<&SessionFetchConfig>,
        tag_filter: &TagFilter,
    ) -> Result<Option<(WorkItem, String, u32)>, ProviderError> {
        let session = session.cloned();
        let tag_filter = tag_filter.clone();
        self.blocking("fetch_work_item", move |conn| {
            SqliteOps::fetch_work_item(
                conn,
                lock_timeout,
                _poll_timeout,
                session.as_ref(),
                &tag_filter,
            )
        })
        .await
    }

    async fn ack_work_item(
        &self,
        token: &str,
        completion: Option<WorkItem>,
    ) -> Result<(), ProviderError> {
        let token = token.to_owned();
        self.blocking("ack_work_item", move |conn| {
            SqliteOps::ack_work_item(conn, &token, completion)
        })
        .await
    }

    async fn renew_work_item_lock(
        &self,
        token: &str,
        extend_for: Duration,
    ) -> Result<(), ProviderError> {
        let token = token.to_owned();
        self.blocking("renew_work_item_lock", move |conn| {
            SqliteOps::renew_work_item_lock(conn, &token, extend_for)
        })
        .await
    }

    async fn abandon_work_item(
        &self,
        token: &str,
        delay: Option<Duration>,
        ignore_attempt: bool,
    ) -> Result<(), ProviderError> {
        let token = token.to_owned();
        self.blocking("abandon_work_item", move |conn| {
            SqliteOps::abandon_work_item(conn, &token, delay, ignore_attempt)
        })
        .await
    }

    async fn renew_orchestration_item_lock(
        &self,
        token: &str,
        extend_for: Duration,
    ) -> Result<(), ProviderError> {
        let token = token.to_owned();
        self.blocking("renew_orchestration_item_lock", move |conn| {
            SqliteOps::renew_orchestration_item_lock(conn, &token, extend_for)
        })
        .await
    }

    async fn abandon_orchestration_item(
        &self,
        lock_token: &str,
        delay: Option<Duration>,
        ignore_attempt: bool,
    ) -> Result<(), ProviderError> {
        let lock_token = lock_token.to_owned();
        self.blocking("abandon_orchestration_item", move |conn| {
            SqliteOps::abandon_orchestration_item(conn, &lock_token, delay, ignore_attempt)
        })
        .await
    }

    async fn renew_session_lock(
        &self,
        owner_ids: &[&str],
        extend_for: Duration,
        idle_timeout: Duration,
    ) -> Result<usize, ProviderError> {
        let owner_ids: Vec<String> = owner_ids.iter().map(|id| (*id).to_owned()).collect();
        self.blocking("renew_session_lock", move |conn| {
            SqliteOps::renew_session_lock(
                conn,
                &owner_ids.iter().map(String::as_str).collect::<Vec<_>>(),
                extend_for,
                idle_timeout,
            )
        })
        .await
    }

    async fn cleanup_orphaned_sessions(
        &self,
        _idle_timeout: Duration,
    ) -> Result<usize, ProviderError> {
        self.blocking("cleanup_orphaned_sessions", move |conn| {
            SqliteOps::cleanup_orphaned_sessions(conn, _idle_timeout)
        })
        .await
    }

    async fn get_custom_status(
        &self,
        instance: &str,
        last_seen_version: u64,
    ) -> Result<Option<(Option<String>, u64)>, ProviderError> {
        let instance = instance.to_owned();
        self.blocking("get_custom_status", move |conn| {
            SqliteOps::get_custom_status(conn, &instance, last_seen_version)
        })
        .await
    }

    async fn get_kv_value(
        &self,
        instance: &str,
        key: &str,
    ) -> Result<Option<String>, ProviderError> {
        let instance = instance.to_owned();
        let key = key.to_owned();
        self.blocking("get_kv_value", move |conn| {
            SqliteOps::get_kv_value(conn, &instance, &key)
        })
        .await
    }

    async fn get_kv_all_values(
        &self,
        instance: &str,
    ) -> Result<std::collections::HashMap<String, String>, ProviderError> {
        let instance = instance.to_owned();
        self.blocking("get_kv_all_values", move |conn| {
            SqliteOps::get_kv_all_values(conn, &instance)
        })
        .await
    }

    async fn get_instance_stats(
        &self,
        instance: &str,
    ) -> Result<Option<duroxide::SystemStats>, ProviderError> {
        let instance = instance.to_owned();
        self.blocking("get_instance_stats", move |conn| {
            SqliteOps::get_instance_stats(conn, &instance)
        })
        .await
    }
}

#[async_trait::async_trait]
impl ProviderAdmin for RusqliteProvider {
    async fn list_instances(&self) -> Result<Vec<String>, ProviderError> {
        self.blocking("list_instances", move |conn| {
            SqliteOps::list_instances(conn)
        })
        .await
    }

    async fn list_instances_by_status(&self, status: &str) -> Result<Vec<String>, ProviderError> {
        let status = status.to_owned();
        self.blocking("list_instances_by_status", move |conn| {
            SqliteOps::list_instances_by_status(conn, &status)
        })
        .await
    }

    async fn list_executions(&self, instance: &str) -> Result<Vec<u64>, ProviderError> {
        let instance = instance.to_owned();
        self.blocking("list_executions", move |conn| {
            SqliteOps::list_executions(conn, &instance)
        })
        .await
    }

    async fn read_history_with_execution_id(
        &self,
        instance: &str,
        execution_id: u64,
    ) -> Result<Vec<Event>, ProviderError> {
        let instance = instance.to_owned();
        self.blocking("read_history_with_execution_id", move |conn| {
            SqliteOps::read_history_with_execution_id(conn, &instance, execution_id)
        })
        .await
    }

    async fn read_history(&self, instance: &str) -> Result<Vec<Event>, ProviderError> {
        let instance = instance.to_owned();
        self.blocking("read_history", move |conn| {
            SqliteOps::read_history(conn, &instance)
        })
        .await
    }

    async fn latest_execution_id(&self, instance: &str) -> Result<u64, ProviderError> {
        let instance = instance.to_owned();
        self.blocking("latest_execution_id", move |conn| {
            SqliteOps::latest_execution_id(conn, &instance)
        })
        .await
    }

    async fn get_instance_info(&self, instance: &str) -> Result<InstanceInfo, ProviderError> {
        let instance = instance.to_owned();
        self.blocking("get_instance_info", move |conn| {
            SqliteOps::get_instance_info(conn, &instance)
        })
        .await
    }

    async fn get_execution_info(
        &self,
        instance: &str,
        execution_id: u64,
    ) -> Result<ExecutionInfo, ProviderError> {
        let instance = instance.to_owned();
        self.blocking("get_execution_info", move |conn| {
            SqliteOps::get_execution_info(conn, &instance, execution_id)
        })
        .await
    }

    async fn get_system_metrics(&self) -> Result<SystemMetrics, ProviderError> {
        self.blocking("get_system_metrics", move |conn| {
            SqliteOps::get_system_metrics(conn)
        })
        .await
    }

    async fn get_queue_depths(&self) -> Result<QueueDepths, ProviderError> {
        self.blocking("get_queue_depths", move |conn| {
            SqliteOps::get_queue_depths(conn)
        })
        .await
    }

    async fn list_children(&self, instance_id: &str) -> Result<Vec<String>, ProviderError> {
        let instance_id = instance_id.to_owned();
        self.blocking("list_children", move |conn| {
            SqliteOps::list_children(conn, &instance_id)
        })
        .await
    }

    async fn get_parent_id(&self, instance_id: &str) -> Result<Option<String>, ProviderError> {
        let instance_id = instance_id.to_owned();
        self.blocking("get_parent_id", move |conn| {
            SqliteOps::get_parent_id(conn, &instance_id)
        })
        .await
    }

    async fn delete_instances_atomic(
        &self,
        ids: &[String],
        force: bool,
    ) -> Result<DeleteInstanceResult, ProviderError> {
        let ids = ids.to_vec();
        self.blocking("delete_instances_atomic", move |conn| {
            SqliteOps::delete_instances_atomic(conn, &ids, force)
        })
        .await
    }

    async fn delete_instance_bulk(
        &self,
        filter: InstanceFilter,
    ) -> Result<DeleteInstanceResult, ProviderError> {
        self.blocking("delete_instance_bulk", move |conn| {
            SqliteOps::delete_instance_bulk(conn, filter)
        })
        .await
    }

    async fn prune_executions(
        &self,
        instance_id: &str,
        options: PruneOptions,
    ) -> Result<PruneResult, ProviderError> {
        let instance_id = instance_id.to_owned();
        self.blocking("prune_executions", move |conn| {
            SqliteOps::prune_executions(conn, &instance_id, options)
        })
        .await
    }

    async fn prune_executions_bulk(
        &self,
        filter: InstanceFilter,
        options: PruneOptions,
    ) -> Result<PruneResult, ProviderError> {
        self.blocking("prune_executions_bulk", move |conn| {
            SqliteOps::prune_executions_bulk(conn, filter, options)
        })
        .await
    }
}

#[cfg(test)]
#[path = "../tests/unit/statement_cache.rs"]
mod statement_cache_tests;
