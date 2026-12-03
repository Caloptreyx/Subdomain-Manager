use crate::providers::{DnsProvider, DnsRecordType, StoredRecord};
use chrono::{DateTime, Utc};
use serde::Serialize;
use shared::database::Database;
use sqlx::types::Json;
use utoipa::ToSchema;
use uuid::Uuid;

pub fn is_pg_error_code(err: &sqlx::Error, code: &str) -> bool {
    matches!(err, sqlx::Error::Database(db_err) if db_err.code().as_deref() == Some(code))
}

pub fn is_unique_violation(err: &sqlx::Error) -> bool {
    is_pg_error_code(err, "23505")
}

pub fn is_unique_violation_anyhow(err: &anyhow::Error) -> bool {
    err.downcast_ref::<sqlx::Error>()
        .is_some_and(is_unique_violation)
}

pub fn is_foreign_key_violation(err: &sqlx::Error) -> bool {
    is_pg_error_code(err, "23503")
}

/// Escapes `LIKE`/`ILIKE` wildcards (`\`, `%`, `_`) using `\` as the escape character.
pub(crate) fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

/// Deduplicates UUID slices while preserving first-seen order.
pub(crate) fn dedup_uuids(uuids: &[Uuid]) -> Vec<Uuid> {
    let mut seen = std::collections::HashSet::with_capacity(uuids.len());
    uuids
        .iter()
        .copied()
        .filter(|uuid| seen.insert(*uuid))
        .collect()
}

/// A configured DNS zone (e.g. a Cloudflare zone or Bunny DNS zone) that
/// subdomains can be created under.
#[derive(sqlx::FromRow, Clone)]
pub struct Domain {
    pub uuid: Uuid,
    pub domain: String,
    pub provider: String,
    pub zone_id: String,
    /// Encrypted provider credential - never exposed via the API.
    pub credential: String,
    pub enabled: bool,
    pub allowed_nest_uuids: Vec<Uuid>,
    pub allowed_egg_uuids: Vec<Uuid>,
    pub created: DateTime<Utc>,
}

impl Domain {
    /// Whether a server with the given `nest_uuid` and `egg_uuid` is allowed to
    /// use this domain. Empty scoping arrays allow all servers; if either array
    /// is non-empty, matching either the nest or the egg permits access.
    pub fn allows_server(&self, nest_uuid: Uuid, egg_uuid: Uuid) -> bool {
        if self.allowed_nest_uuids.is_empty() && self.allowed_egg_uuids.is_empty() {
            return true;
        }
        self.allowed_nest_uuids.contains(&nest_uuid) || self.allowed_egg_uuids.contains(&egg_uuid)
    }

    /// Decrypts the stored credential and builds a provider client.
    pub async fn provider_client(
        &self,
        database: &Database,
    ) -> Result<Box<dyn DnsProvider>, anyhow::Error> {
        let credential = database.decrypt_base64(&self.credential).await?;
        crate::providers::build(&self.provider, &self.zone_id, &credential)
    }

    pub async fn by_uuid_write(
        database: &Database,
        uuid: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM dev_caloptreyx_subdomains_domains WHERE uuid = $1")
            .bind(uuid)
            .fetch_optional(database.write())
            .await
    }

    pub async fn by_domain(database: &Database, domain: &str) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(
            "SELECT * FROM dev_caloptreyx_subdomains_domains WHERE domain = $1",
        )
        .bind(domain)
        .fetch_optional(database.read())
        .await
    }

    pub async fn all(database: &Database, only_enabled: bool) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(
            "SELECT * FROM dev_caloptreyx_subdomains_domains
             WHERE ($1::boolean IS NULL OR enabled = $1) ORDER BY created",
        )
        .bind(only_enabled.then_some(true))
        .fetch_all(database.read())
        .await
    }

    /// Encrypts `credential` and inserts the domain.
    pub async fn insert(
        database: &Database,
        domain: &str,
        provider: &str,
        zone_id: &str,
        credential: &str,
        allowed_nest_uuids: &[Uuid],
        allowed_egg_uuids: &[Uuid],
    ) -> Result<Self, anyhow::Error> {
        let credential = database.encrypt_base64(credential.to_string()).await?;
        let allowed_nest_uuids = dedup_uuids(allowed_nest_uuids);
        let allowed_egg_uuids = dedup_uuids(allowed_egg_uuids);

        Ok(sqlx::query_as::<_, Self>(
            "INSERT INTO dev_caloptreyx_subdomains_domains
                 (domain, provider, zone_id, credential, allowed_nest_uuids, allowed_egg_uuids)
             VALUES ($1, $2, $3, $4, $5, $6) RETURNING *",
        )
        .bind(domain)
        .bind(provider)
        .bind(zone_id)
        .bind(credential.as_str())
        .bind(&allowed_nest_uuids)
        .bind(&allowed_egg_uuids)
        .fetch_one(database.write())
        .await?)
    }

    /// Updates provided fields; `credential` is plaintext and stored encrypted.
    #[allow(clippy::too_many_arguments)]
    pub async fn update(
        &mut self,
        database: &Database,
        domain: Option<&str>,
        provider: Option<&str>,
        zone_id: Option<&str>,
        credential: Option<&str>,
        enabled: Option<bool>,
        allowed_nest_uuids: Option<&[Uuid]>,
        allowed_egg_uuids: Option<&[Uuid]>,
    ) -> Result<(), anyhow::Error> {
        let next_domain = domain.unwrap_or(&self.domain);
        let next_provider = provider.unwrap_or(&self.provider);
        let next_zone_id = zone_id.unwrap_or(&self.zone_id);
        let next_credential = match credential {
            Some(credential) => database
                .encrypt_base64(credential.to_string())
                .await?
                .to_string(),
            None => self.credential.clone(),
        };
        let next_enabled = enabled.unwrap_or(self.enabled);
        let next_nests = allowed_nest_uuids
            .map(dedup_uuids)
            .unwrap_or_else(|| self.allowed_nest_uuids.clone());
        let next_eggs = allowed_egg_uuids
            .map(dedup_uuids)
            .unwrap_or_else(|| self.allowed_egg_uuids.clone());

        sqlx::query(
            "UPDATE dev_caloptreyx_subdomains_domains
             SET domain = $2, provider = $3, zone_id = $4, credential = $5,
                 enabled = $6, allowed_nest_uuids = $7, allowed_egg_uuids = $8
             WHERE uuid = $1",
        )
        .bind(self.uuid)
        .bind(next_domain)
        .bind(next_provider)
        .bind(next_zone_id)
        .bind(&next_credential)
        .bind(next_enabled)
        .bind(&next_nests)
        .bind(&next_eggs)
        .execute(database.write())
        .await?;

        self.domain = next_domain.to_string();
        self.provider = next_provider.to_string();
        self.zone_id = next_zone_id.to_string();
        self.credential = next_credential;
        self.enabled = next_enabled;
        self.allowed_nest_uuids = next_nests;
        self.allowed_egg_uuids = next_eggs;

        Ok(())
    }

    pub async fn set_enabled(&mut self, database: &Database, enabled: bool) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE dev_caloptreyx_subdomains_domains SET enabled = $2 WHERE uuid = $1")
            .bind(self.uuid)
            .bind(enabled)
            .execute(database.write())
            .await?;
        self.enabled = enabled;
        Ok(())
    }

    pub async fn delete(&self, database: &Database) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM dev_caloptreyx_subdomains_domains WHERE uuid = $1")
            .bind(self.uuid)
            .execute(database.write())
            .await?;
        Ok(())
    }
}

/// A created subdomain row.
#[derive(sqlx::FromRow, Clone)]
pub struct Subdomain {
    pub uuid: Uuid,
    pub server_uuid: Uuid,
    pub domain_uuid: Uuid,
    /// NULL when the allocation was deleted or the server was transferred.
    pub allocation_uuid: Option<Uuid>,
    pub name: String,
    pub records: Json<Vec<StoredRecord>>,
    pub created: DateTime<Utc>,
}

/// Flat row for joined subdomain queries (domain, server and allocation data
/// in one SELECT).
#[derive(sqlx::FromRow)]
pub struct JoinedSubdomain {
    pub uuid: Uuid,
    pub server_uuid: Uuid,
    pub domain_uuid: Uuid,
    pub allocation_uuid: Option<Uuid>,
    pub name: String,
    pub records: Json<Vec<StoredRecord>>,
    pub created: DateTime<Utc>,

    pub domain_name: String,
    pub server_name: String,
    pub alloc_ip: Option<sqlx::types::ipnetwork::IpNetwork>,
    pub alloc_ip_alias: Option<String>,
    pub alloc_port: Option<i32>,
}

const SUBDOMAIN_JOIN_COLUMNS: &str = "
        s.uuid, s.server_uuid, s.domain_uuid, s.allocation_uuid, s.name, s.records, s.created,
        d.domain AS domain_name, sv.name AS server_name,
        na.ip AS alloc_ip, na.ip_alias AS alloc_ip_alias, na.port AS alloc_port";

const SUBDOMAIN_JOIN_FROM: &str = "
    FROM dev_caloptreyx_subdomains_subdomains s
    JOIN dev_caloptreyx_subdomains_domains d ON d.uuid = s.domain_uuid
    JOIN servers sv ON sv.uuid = s.server_uuid
    LEFT JOIN server_allocations sa ON sa.uuid = s.allocation_uuid
    LEFT JOIN node_allocations na ON na.uuid = sa.allocation_uuid";

const SUBDOMAIN_SEARCH_WHERE: &str = "
    WHERE ($1::text IS NULL
       OR s.name ILIKE '%' || $1 || '%' ESCAPE '\\'
       OR d.domain ILIKE '%' || $1 || '%' ESCAPE '\\'
       OR sv.name ILIKE '%' || $1 || '%' ESCAPE '\\')
      AND ($2::uuid IS NULL OR s.domain_uuid = $2)";

impl Subdomain {
    pub async fn by_uuid(database: &Database, uuid: Uuid) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(
            "SELECT * FROM dev_caloptreyx_subdomains_subdomains WHERE uuid = $1",
        )
        .bind(uuid)
        .fetch_optional(database.read())
        .await
    }

    pub async fn exists_by_domain_and_name(
        database: &Database,
        domain_uuid: Uuid,
        name: &str,
        exclude_uuid: Option<Uuid>,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS(
                 SELECT 1 FROM dev_caloptreyx_subdomains_subdomains
                 WHERE domain_uuid = $1 AND name = $2
                   AND ($3::uuid IS NULL OR uuid != $3)
             )",
        )
        .bind(domain_uuid)
        .bind(name)
        .bind(exclude_uuid)
        .fetch_one(database.write())
        .await
    }

    /// Joined lookup on the write pool for read-after-write replica safety.
    pub async fn by_uuid_joined_write(
        database: &Database,
        uuid: Uuid,
    ) -> Result<Option<JoinedSubdomain>, sqlx::Error> {
        sqlx::query_as::<_, JoinedSubdomain>(sqlx::AssertSqlSafe(format!(
            "SELECT {SUBDOMAIN_JOIN_COLUMNS} {SUBDOMAIN_JOIN_FROM} WHERE s.uuid = $1"
        )))
        .bind(uuid)
        .fetch_optional(database.write())
        .await
    }

    /// Joined listing for one server.
    pub async fn all_by_server_uuid(
        database: &Database,
        server_uuid: Uuid,
    ) -> Result<Vec<JoinedSubdomain>, sqlx::Error> {
        sqlx::query_as::<_, JoinedSubdomain>(sqlx::AssertSqlSafe(format!(
            "SELECT {SUBDOMAIN_JOIN_COLUMNS} {SUBDOMAIN_JOIN_FROM}
             WHERE s.server_uuid = $1 ORDER BY s.created"
        )))
        .bind(server_uuid)
        .fetch_all(database.read())
        .await
    }

    /// Paginated joined listing across all servers, searched by subdomain
    /// name, domain or server name, and optionally filtered by `domain_uuid`.
    pub async fn all_with_pagination(
        database: &Database,
        page: i64,
        per_page: i64,
        search: Option<&str>,
        domain_uuid: Option<Uuid>,
    ) -> Result<shared::models::Pagination<ApiAdminSubdomain>, sqlx::Error> {
        struct Row {
            total: i64,
            inner: JoinedSubdomain,
        }

        impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for Row {
            fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
                use sqlx::Row;
                Ok(Self {
                    total: row.try_get("total")?,
                    inner: JoinedSubdomain::from_row(row)?,
                })
            }
        }

        let escaped_search = search.map(escape_like);

        let rows = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(format!(
            "SELECT {SUBDOMAIN_JOIN_COLUMNS}, COUNT(*) OVER() AS total {SUBDOMAIN_JOIN_FROM}
             {SUBDOMAIN_SEARCH_WHERE}
             ORDER BY s.created LIMIT $3 OFFSET $4"
        )))
        .bind(escaped_search.as_deref())
        .bind(domain_uuid)
        .bind(per_page)
        .bind(per_page * (page - 1))
        .fetch_all(database.read())
        .await?;

        let total = if let Some(first) = rows.first() {
            first.total
        } else if page > 1 {
            sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) {SUBDOMAIN_JOIN_FROM} {SUBDOMAIN_SEARCH_WHERE}"
            )))
            .bind(escaped_search.as_deref())
            .bind(domain_uuid)
            .fetch_one(database.read())
            .await?
        } else {
            0
        };

        Ok(shared::models::Pagination {
            total,
            per_page,
            page,
            data: rows.into_iter().map(|row| row.inner.into_api()).collect(),
        })
    }

    /// Subdomain count per domain, for the admin domain listing.
    pub async fn counts_by_domain(
        database: &Database,
    ) -> Result<std::collections::HashMap<Uuid, i64>, sqlx::Error> {
        let rows: Vec<(Uuid, i64)> = sqlx::query_as(
            "SELECT domain_uuid, COUNT(*) FROM dev_caloptreyx_subdomains_subdomains
             GROUP BY domain_uuid",
        )
        .fetch_all(database.read())
        .await?;
        Ok(rows.into_iter().collect())
    }

    pub async fn count_by_domain_uuid(
        database: &Database,
        domain_uuid: Uuid,
    ) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM dev_caloptreyx_subdomains_subdomains WHERE domain_uuid = $1",
        )
        .bind(domain_uuid)
        .fetch_one(database.write())
        .await
    }

    pub async fn all_by_domain_uuid_write(
        database: &Database,
        domain_uuid: Uuid,
    ) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(
            "SELECT * FROM dev_caloptreyx_subdomains_subdomains WHERE domain_uuid = $1",
        )
        .bind(domain_uuid)
        .fetch_all(database.write())
        .await
    }

    pub async fn update_records(
        &mut self,
        database: &Database,
        records: &[StoredRecord],
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE dev_caloptreyx_subdomains_subdomains SET records = $2 WHERE uuid = $1")
            .bind(self.uuid)
            .bind(Json(records))
            .execute(database.write())
            .await?;

        self.records = Json(records.to_vec());
        Ok(())
    }

    pub async fn update_allocation_and_records(
        &mut self,
        database: &Database,
        allocation_uuid: Option<Uuid>,
        records: &[StoredRecord],
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE dev_caloptreyx_subdomains_subdomains
             SET allocation_uuid = $2, records = $3 WHERE uuid = $1",
        )
        .bind(self.uuid)
        .bind(allocation_uuid)
        .bind(Json(records))
        .execute(database.write())
        .await?;

        self.allocation_uuid = allocation_uuid;
        self.records = Json(records.to_vec());
        Ok(())
    }

    pub async fn delete_by_uuids(database: &Database, uuids: &[Uuid]) -> Result<(), sqlx::Error> {
        if uuids.is_empty() {
            return Ok(());
        }
        sqlx::query("DELETE FROM dev_caloptreyx_subdomains_subdomains WHERE uuid = ANY($1)")
            .bind(uuids)
            .execute(database.write())
            .await?;
        Ok(())
    }

    pub async fn delete(&self, database: &Database) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM dev_caloptreyx_subdomains_subdomains WHERE uuid = $1")
            .bind(self.uuid)
            .execute(database.write())
            .await?;
        Ok(())
    }
}

/// Durable DNS record cleanup job queued inside server/allocation delete
/// transactions and drained asynchronously with exponential backoff.
#[derive(sqlx::FromRow, Clone)]
pub struct CleanupJob {
    pub id: i64,
    pub domain_uuid: Uuid,
    pub records: Json<Vec<StoredRecord>>,
    pub attempts: i32,
}

/// Joined cleanup queue row including the owning domain name for the admin UI.
#[derive(sqlx::FromRow)]
pub struct JoinedCleanupJob {
    pub id: i64,
    pub domain_uuid: Uuid,
    pub domain_name: String,
    pub records: Json<Vec<StoredRecord>>,
    pub attempts: i32,
    pub last_error: Option<String>,
    pub next_attempt: DateTime<Utc>,
    pub created: DateTime<Utc>,
}

impl CleanupJob {
    /// Enqueues a set of DNS records for background deletion (no-op if empty).
    pub async fn enqueue(
        database: &Database,
        domain_uuid: Uuid,
        records: &[StoredRecord],
    ) -> Result<(), sqlx::Error> {
        if records.is_empty() {
            return Ok(());
        }
        sqlx::query(
            "INSERT INTO dev_caloptreyx_subdomains_cleanup (domain_uuid, records)
             VALUES ($1, $2)",
        )
        .bind(domain_uuid)
        .bind(Json(records))
        .execute(database.write())
        .await?;
        Ok(())
    }

    pub async fn by_id(database: &Database, id: i64) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(
            "SELECT id, domain_uuid, records, attempts
             FROM dev_caloptreyx_subdomains_cleanup
             WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(database.write())
        .await
    }

    pub async fn all_joined(database: &Database) -> Result<Vec<JoinedCleanupJob>, sqlx::Error> {
        sqlx::query_as::<_, JoinedCleanupJob>(
            "SELECT c.id, c.domain_uuid, d.domain AS domain_name, c.records,
                    c.attempts, c.last_error, c.next_attempt, c.created
             FROM dev_caloptreyx_subdomains_cleanup c
             JOIN dev_caloptreyx_subdomains_domains d ON d.uuid = c.domain_uuid
             ORDER BY c.next_attempt ASC, c.id ASC",
        )
        .fetch_all(database.read())
        .await
    }

    /// Enqueues all non-empty DNS record sets for a server being deleted inside
    /// the caller's transaction.
    pub async fn enqueue_for_server_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        server_uuid: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO dev_caloptreyx_subdomains_cleanup (domain_uuid, records)
             SELECT domain_uuid, records
             FROM dev_caloptreyx_subdomains_subdomains
             WHERE server_uuid = $1 AND jsonb_array_length(records) > 0",
        )
        .bind(server_uuid)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    /// Enqueues DNS records for subdomains bound to `allocation_uuid` and clears
    /// their allocation/records inside the caller's transaction.
    pub async fn enqueue_and_clear_for_allocation_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        allocation_uuid: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO dev_caloptreyx_subdomains_cleanup (domain_uuid, records)
             SELECT domain_uuid, records
             FROM dev_caloptreyx_subdomains_subdomains
             WHERE allocation_uuid = $1 AND jsonb_array_length(records) > 0",
        )
        .bind(allocation_uuid)
        .execute(&mut **tx)
        .await?;

        sqlx::query(
            "UPDATE dev_caloptreyx_subdomains_subdomains
             SET allocation_uuid = NULL, records = '[]'::jsonb
             WHERE allocation_uuid = $1",
        )
        .bind(allocation_uuid)
        .execute(&mut **tx)
        .await?;

        Ok(())
    }

    /// Atomically enqueues DNS records and detaches all subdomains of a
    /// transferred server.
    pub async fn enqueue_and_clear_for_server_transfer(
        database: &Database,
        server_uuid: Uuid,
    ) -> Result<(), sqlx::Error> {
        let mut tx = database.write().begin().await?;

        sqlx::query(
            "INSERT INTO dev_caloptreyx_subdomains_cleanup (domain_uuid, records)
             SELECT domain_uuid, records
             FROM dev_caloptreyx_subdomains_subdomains
             WHERE server_uuid = $1 AND jsonb_array_length(records) > 0",
        )
        .bind(server_uuid)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE dev_caloptreyx_subdomains_subdomains
             SET allocation_uuid = NULL, records = '[]'::jsonb
             WHERE server_uuid = $1",
        )
        .bind(server_uuid)
        .execute(&mut *tx)
        .await?;

        tx.commit().await
    }

    pub async fn count_by_domain_uuid(
        database: &Database,
        domain_uuid: Uuid,
    ) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM dev_caloptreyx_subdomains_cleanup WHERE domain_uuid = $1",
        )
        .bind(domain_uuid)
        .fetch_one(database.write())
        .await
    }

    pub async fn due(database: &Database, limit: i64) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(
            "SELECT id, domain_uuid, records, attempts
             FROM dev_caloptreyx_subdomains_cleanup
             WHERE next_attempt <= now()
             ORDER BY next_attempt ASC, id ASC
             LIMIT $1",
        )
        .bind(limit)
        .fetch_all(database.write())
        .await
    }

    pub async fn delete(database: &Database, id: i64) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM dev_caloptreyx_subdomains_cleanup WHERE id = $1")
            .bind(id)
            .execute(database.write())
            .await?;
        Ok(())
    }

    pub async fn delete_returning(database: &Database, id: i64) -> Result<bool, sqlx::Error> {
        let deleted: Option<i64> = sqlx::query_scalar(
            "DELETE FROM dev_caloptreyx_subdomains_cleanup WHERE id = $1 RETURNING id",
        )
        .bind(id)
        .fetch_optional(database.write())
        .await?;
        Ok(deleted.is_some())
    }

    pub async fn reschedule(
        database: &Database,
        id: i64,
        records: &[StoredRecord],
        attempts: i32,
        last_error: &str,
        next_attempt: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE dev_caloptreyx_subdomains_cleanup
             SET records = $2, attempts = $3, last_error = $4, next_attempt = $5
             WHERE id = $1",
        )
        .bind(id)
        .bind(Json(records))
        .bind(attempts)
        .bind(last_error)
        .bind(next_attempt)
        .execute(database.write())
        .await?;
        Ok(())
    }
}

#[derive(ToSchema, Serialize)]
pub struct ApiDomainRef {
    pub uuid: Uuid,
    pub domain: String,
}

/// Admin domain listing shape - credential is never exposed.
#[derive(ToSchema, Serialize)]
pub struct ApiDomain {
    pub uuid: Uuid,
    pub domain: String,
    pub provider: String,
    pub zone_id: String,
    pub enabled: bool,
    pub allowed_nest_uuids: Vec<Uuid>,
    pub allowed_egg_uuids: Vec<Uuid>,
    pub subdomain_count: i64,
    pub created: DateTime<Utc>,
}

impl Domain {
    pub fn into_api(self, subdomain_count: i64) -> ApiDomain {
        ApiDomain {
            uuid: self.uuid,
            domain: self.domain,
            provider: self.provider,
            zone_id: self.zone_id,
            enabled: self.enabled,
            allowed_nest_uuids: self.allowed_nest_uuids,
            allowed_egg_uuids: self.allowed_egg_uuids,
            subdomain_count,
            created: self.created,
        }
    }
}

#[derive(ToSchema, Serialize)]
pub struct ApiAllocationRef {
    pub uuid: Uuid,
    pub ip: String,
    pub ip_alias: Option<String>,
    pub port: i32,
}

#[derive(ToSchema, Serialize)]
pub struct ApiStoredRecord {
    pub record_type: DnsRecordType,
    pub name: String,
    pub content: String,
}

#[derive(ToSchema, Serialize)]
pub struct ApiCleanupJob {
    pub id: i64,
    pub domain_uuid: Uuid,
    pub domain: String,
    pub record_count: usize,
    pub records: Vec<ApiStoredRecord>,
    pub attempts: i32,
    pub last_error: Option<String>,
    pub next_attempt: DateTime<Utc>,
    pub created: DateTime<Utc>,
}

impl JoinedCleanupJob {
    pub fn into_api(self) -> ApiCleanupJob {
        let records: Vec<ApiStoredRecord> = self
            .records
            .iter()
            .map(|record| ApiStoredRecord {
                record_type: record.record_type,
                name: record.name.clone(),
                content: record.content.clone(),
            })
            .collect();
        ApiCleanupJob {
            id: self.id,
            domain_uuid: self.domain_uuid,
            domain: self.domain_name,
            record_count: records.len(),
            records,
            attempts: self.attempts,
            last_error: self.last_error,
            next_attempt: self.next_attempt,
            created: self.created,
        }
    }
}

/// Public shape of a subdomain (client + embedded in admin responses).
#[derive(ToSchema, Serialize)]
pub struct ApiSubdomain {
    pub uuid: Uuid,
    pub name: String,
    pub fqdn: String,
    pub domain: ApiDomainRef,
    pub allocation: Option<ApiAllocationRef>,
    pub records: Vec<ApiStoredRecord>,
    pub created: DateTime<Utc>,
}

#[derive(ToSchema, Serialize)]
pub struct ApiServerRef {
    pub uuid: Uuid,
    pub name: String,
}

/// Admin listing shape: subdomain plus the owning server.
#[derive(ToSchema, Serialize)]
pub struct ApiAdminSubdomain {
    #[serde(flatten)]
    #[schema(inline)]
    pub subdomain: ApiSubdomain,
    pub server: ApiServerRef,
}

impl JoinedSubdomain {
    pub fn fqdn(&self) -> String {
        format!("{}.{}", self.name, self.domain_name)
    }

    fn allocation_ref(&self) -> Option<ApiAllocationRef> {
        match (self.allocation_uuid, self.alloc_ip) {
            (Some(uuid), Some(ip)) => Some(ApiAllocationRef {
                uuid,
                ip: ip.ip().to_string(),
                ip_alias: self.alloc_ip_alias.clone(),
                port: self.alloc_port.unwrap_or_default(),
            }),
            _ => None,
        }
    }

    fn api_records(&self) -> Vec<ApiStoredRecord> {
        self.records
            .iter()
            .map(|record| ApiStoredRecord {
                record_type: record.record_type,
                name: record.name.clone(),
                content: record.content.clone(),
            })
            .collect()
    }

    pub fn into_api(self) -> ApiAdminSubdomain {
        ApiAdminSubdomain {
            subdomain: ApiSubdomain {
                uuid: self.uuid,
                name: self.name.clone(),
                fqdn: self.fqdn(),
                domain: ApiDomainRef {
                    uuid: self.domain_uuid,
                    domain: self.domain_name.clone(),
                },
                allocation: self.allocation_ref(),
                records: self.api_records(),
                created: self.created,
            },
            server: ApiServerRef {
                uuid: self.server_uuid,
                name: self.server_name,
            },
        }
    }

    pub fn into_subdomain_api(self) -> ApiSubdomain {
        ApiSubdomain {
            uuid: self.uuid,
            name: self.name.clone(),
            fqdn: self.fqdn(),
            domain: ApiDomainRef {
                uuid: self.domain_uuid,
                domain: self.domain_name.clone(),
            },
            allocation: self.allocation_ref(),
            records: self.api_records(),
            created: self.created,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Domain, dedup_uuids, escape_like};
    use chrono::Utc;
    use uuid::Uuid;

    fn sample_domain(nests: Vec<Uuid>, eggs: Vec<Uuid>) -> Domain {
        Domain {
            uuid: Uuid::from_u128(1),
            domain: "example.com".to_string(),
            provider: "cloudflare".to_string(),
            zone_id: "0123456789abcdef0123456789abcdef".to_string(),
            credential: "enc".to_string(),
            enabled: true,
            allowed_nest_uuids: nests,
            allowed_egg_uuids: eggs,
            created: Utc::now(),
        }
    }

    #[test]
    fn escape_like_escapes_wildcards_and_backslash() {
        assert_eq!(escape_like("plain-text.com"), "plain-text.com");
        assert_eq!(escape_like("100%_test\\a"), "100\\%\\_test\\\\a");
        assert_eq!(escape_like(""), "");
    }

    #[test]
    fn dedup_uuids_preserves_order_and_removes_duplicates() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let c = Uuid::from_u128(3);
        assert_eq!(dedup_uuids(&[b, a, b, c, a]), vec![b, a, c]);
        assert!(dedup_uuids(&[]).is_empty());
    }

    #[test]
    fn domain_scoping_allows_all_when_empty() {
        let domain = sample_domain(vec![], vec![]);
        assert!(domain.allows_server(Uuid::from_u128(10), Uuid::from_u128(20)));
        assert!(domain.allows_server(Uuid::from_u128(99), Uuid::from_u128(88)));
    }

    #[test]
    fn domain_scoping_matches_nest_or_egg() {
        let nest_a = Uuid::from_u128(10);
        let nest_b = Uuid::from_u128(11);
        let egg_x = Uuid::from_u128(20);
        let egg_y = Uuid::from_u128(21);

        let nest_only = sample_domain(vec![nest_a], vec![]);
        assert!(nest_only.allows_server(nest_a, egg_x));
        assert!(nest_only.allows_server(nest_a, egg_y));
        assert!(!nest_only.allows_server(nest_b, egg_x));

        let egg_only = sample_domain(vec![], vec![egg_x]);
        assert!(egg_only.allows_server(nest_a, egg_x));
        assert!(egg_only.allows_server(nest_b, egg_x));
        assert!(!egg_only.allows_server(nest_a, egg_y));

        let both = sample_domain(vec![nest_a], vec![egg_x]);
        assert!(both.allows_server(nest_a, egg_y)); // nest matches
        assert!(both.allows_server(nest_b, egg_x)); // egg matches
        assert!(both.allows_server(nest_a, egg_x)); // both match
        assert!(!both.allows_server(nest_b, egg_y)); // neither matches
    }
}
