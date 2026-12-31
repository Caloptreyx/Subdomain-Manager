//! Subdomain operations shared by the server and admin routes.
use crate::{
    db::{ApiStoredRecord, CleanupJob, Domain, Subdomain, is_unique_violation},
    providers::{DnsProvider, DnsRecordInput, DnsRecordType, ProviderRecord, StoredRecord},
    records,
    settings::ExtensionSettingsData,
};
use axum::http::StatusCode;
use serde::Serialize;
use shared::{
    State,
    database::Database,
    models::{server::Server, server_allocation::ServerAllocation},
    response::DisplayError,
};
use sqlx::types::Json;
use std::{net::IpAddr, sync::LazyLock};
use utoipa::ToSchema;
use uuid::Uuid;

/// `^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$` - a single DNS label, 1-63 chars.
static NAME_REGEX: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new("^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$").expect("invalid subdomain name regex")
});

pub fn user_error(message: impl Into<String>, status: StatusCode) -> anyhow::Error {
    DisplayError::new(message.into()).with_status(status).into()
}

fn bad_request(message: impl Into<String>) -> anyhow::Error {
    user_error(message, StatusCode::BAD_REQUEST)
}

async fn settings(state: &State) -> Result<ExtensionSettingsData, anyhow::Error> {
    Ok(state
        .settings
        .get()
        .await?
        .find_extension_settings::<ExtensionSettingsData>()
        .cloned()
        .unwrap_or_default())
}

/// Normalizes a raw subdomain label by trimming whitespace and lowercasing.
pub fn normalize_name(raw: &str) -> String {
    raw.trim().to_lowercase()
}

/// Validates a normalized subdomain label against syntax rules and an optional
/// compiled blacklist.
pub fn validate_name(
    name: &str,
    blacklist: Option<&[regex::Regex]>,
) -> Result<(), &'static str> {
    if !NAME_REGEX.is_match(name) {
        return Err(
            "subdomain name must be 1-63 characters of lowercase letters, numbers and dashes, and may not start or end with a dash",
        );
    }
    if let Some(patterns) = blacklist
        && patterns.iter().any(|pattern| pattern.is_match(name))
    {
        return Err("this subdomain name is not allowed");
    }
    Ok(())
}

/// Preview representation of a DNS record that will be created for a subdomain.
#[derive(ToSchema, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct PreviewRecord {
    pub record_type: DnsRecordType,
    pub name: String,
    pub content: String,
    pub ttl: u32,
    pub proxied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

/// Converts rendered `DnsRecordInput` entries into user-facing preview records.
pub fn to_preview_records(inputs: &[DnsRecordInput]) -> Vec<PreviewRecord> {
    inputs
        .iter()
        .map(|record| match record.record_type {
            DnsRecordType::SRV => PreviewRecord {
                record_type: record.record_type,
                name: record.name.clone(),
                content: format!(
                    "{} {} {} {}",
                    record.priority, record.weight, record.port, record.content
                ),
                ttl: record.ttl,
                proxied: false,
                priority: Some(record.priority),
                weight: Some(record.weight),
                port: Some(record.port),
            },
            _ => PreviewRecord {
                record_type: record.record_type,
                name: record.name.clone(),
                content: record.content.clone(),
                ttl: record.ttl,
                proxied: record.proxied,
                priority: None,
                weight: None,
                port: None,
            },
        })
        .collect()
}

/// Result of a live availability check & DNS record preview.
#[derive(ToSchema, Serialize, Debug, Clone)]
pub struct CheckResult {
    pub available: bool,
    pub reason: Option<String>,
    pub fqdn: String,
    pub records: Vec<PreviewRecord>,
}

/// Attempts to delete each record at `provider`, returning any records whose
/// deletion failed so the caller can enqueue them to the cleanup queue.
pub(crate) async fn delete_records_collect_failed(
    provider: &dyn DnsProvider,
    records: &[StoredRecord],
) -> Vec<StoredRecord> {
    let mut failed = Vec::new();
    for stored in records {
        if let Err(err) = provider.delete_record(&stored.id).await {
            tracing::warn!(
                record = %stored.id,
                name = %stored.name,
                "failed to delete dns record: {err:?}"
            );
            failed.push(stored.clone());
        }
    }
    failed
}

/// Deletes `records` at `provider` and enqueues any records that fail deletion
/// into `dev_caloptreyx_subdomains_cleanup` so no DNS records leak.
async fn delete_or_enqueue_cleanup(
    database: &Database,
    domain_uuid: Uuid,
    provider: &dyn DnsProvider,
    records: &[StoredRecord],
) {
    let failed = delete_records_collect_failed(provider, records).await;
    if !failed.is_empty()
        && let Err(err) = CleanupJob::enqueue(database, domain_uuid, &failed).await
    {
        tracing::error!(
            domain = %domain_uuid,
            count = failed.len(),
            "failed to enqueue dns cleanup job for undeleted records: {err:?}"
        );
    }
}

/// Creates records sequentially; on failure rolls back what was already created
/// and returns both the provider error and any records that failed rollback.
pub(crate) async fn create_dns_records_checked(
    provider: &dyn DnsProvider,
    records: &[DnsRecordInput],
) -> Result<Vec<StoredRecord>, (anyhow::Error, Vec<StoredRecord>)> {
    let mut created = Vec::with_capacity(records.len());

    for record in records {
        match provider.create_record(record).await {
            Ok(stored) => created.push(stored),
            Err(err) => {
                let unrolled = delete_records_collect_failed(provider, &created).await;
                return Err((err, unrolled));
            }
        }
    }

    Ok(created)
}

/// Whether the Reverse Proxy Manager extension's table exists on the given
/// executor.
async fn table_exists<'e, E>(executor: E, table_name: &str) -> Result<bool, sqlx::Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let table: Option<String> = sqlx::query_scalar("SELECT to_regclass($1)::text")
        .bind(table_name)
        .fetch_one(executor)
        .await?;
    Ok(table.is_some())
}

/// Whether the Reverse Proxy Manager extension already serves `fqdn` (checked
/// inside the caller's transaction).
async fn used_by_reverse_proxy_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    fqdn: &str,
) -> Result<bool, anyhow::Error> {
    if !table_exists(&mut **tx, "dev_caloptreyx_reverseproxy_proxies").await? {
        return Ok(false);
    }
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM dev_caloptreyx_reverseproxy_proxies WHERE domain = $1)",
    )
    .bind(fqdn)
    .fetch_one(&mut **tx)
    .await?)
}

async fn used_by_reverse_proxy(database: &Database, fqdn: &str) -> Result<bool, anyhow::Error> {
    if !table_exists(database.write(), "dev_caloptreyx_reverseproxy_proxies").await? {
        return Ok(false);
    }
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM dev_caloptreyx_reverseproxy_proxies WHERE domain = $1)",
    )
    .bind(fqdn)
    .fetch_one(database.write())
    .await?)
}

/// Number of Reverse Proxy Manager proxies created on a managed domain.
pub async fn reverse_proxies_on_domain(
    state: &State,
    domain_uuid: Uuid,
) -> Result<i64, anyhow::Error> {
    if !table_exists(state.database.write(), "dev_caloptreyx_reverseproxy_proxies").await? {
        return Ok(0);
    }
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM dev_caloptreyx_reverseproxy_proxies WHERE managed_domain_uuid = $1",
    )
    .bind(domain_uuid)
    .fetch_one(state.database.write())
    .await?)
}

/// Number of pending Reverse Proxy Manager DNS cleanup jobs referencing a
/// managed domain.
pub async fn reverse_proxy_cleanups_on_domain(
    state: &State,
    domain_uuid: Uuid,
) -> Result<i64, anyhow::Error> {
    if !table_exists(state.database.write(), "dev_caloptreyx_reverseproxy_cleanup").await? {
        return Ok(0);
    }
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM dev_caloptreyx_reverseproxy_cleanup
         WHERE kind = 'dns_record' AND payload->>'managed_domain_uuid' = $1",
    )
    .bind(domain_uuid.to_string())
    .fetch_one(state.database.write())
    .await?)
}

async fn server_allocation(
    state: &State,
    server: &Server,
    allocation_uuid: Uuid,
) -> Result<ServerAllocation, anyhow::Error> {
    ServerAllocation::by_server_uuid_uuid(&state.database, server.uuid, allocation_uuid)
        .await?
        .ok_or_else(|| bad_request("allocation does not belong to this server"))
}

/// Renders the server's record templates (egg, nest or default) for an allocation.
async fn render_records(
    state: &State,
    server: &Server,
    domain: &Domain,
    name: &str,
    allocation: &ServerAllocation,
) -> Result<Vec<DnsRecordInput>, anyhow::Error> {
    let target = records::resolve_target(&allocation.allocation)?;
    let vars = records::Vars {
        name: name.to_string(),
        domain: domain.domain.clone(),
        ip: target.content(),
        port: allocation.allocation.port,
        server: server.uuid,
        server_name: server.name.to_string(),
    };
    records::render_records(
        settings(state)
            .await?
            .records_for(server.egg.uuid, server.egg.nest.uuid),
        &vars,
        &target,
    )
    .map_err(|err| bad_request(err.to_string()))
}

/// Refuses names that already have records at the provider: the extension
/// only manages names it owns outright, so it never adds round-robin records
/// to someone else's name and never deletes records it did not create.
pub(crate) async fn ensure_names_free(
    provider: &dyn DnsProvider,
    record_inputs: &[DnsRecordInput],
) -> Result<(), anyhow::Error> {
    let mut names: Vec<&str> = Vec::with_capacity(record_inputs.len());
    for record in record_inputs {
        if !names.iter().any(|name| name.eq_ignore_ascii_case(&record.name)) {
            names.push(&record.name);
        }
    }

    if let Some(conflict) = provider
        .names_in_use(&names)
        .await
        .map_err(|err| bad_request(format!("failed to check existing dns records: {err}")))?
    {
        return Err(user_error(
            format!("{conflict} already has dns records at the provider"),
            StatusCode::CONFLICT,
        ));
    }

    Ok(())
}

async fn create_records_at(
    database: &Database,
    domain_uuid: Uuid,
    provider: &dyn DnsProvider,
    record_inputs: &[DnsRecordInput],
) -> Result<Vec<StoredRecord>, anyhow::Error> {
    ensure_names_free(provider, record_inputs).await?;
    match create_dns_records_checked(provider, record_inputs).await {
        Ok(records) => Ok(records),
        Err((err, unrolled)) => {
            if !unrolled.is_empty()
                && let Err(enqueue_err) =
                    CleanupJob::enqueue(database, domain_uuid, &unrolled).await
            {
                tracing::error!(
                    domain = %domain_uuid,
                    count = unrolled.len(),
                    "failed to enqueue rollback dns cleanup job: {enqueue_err:?}"
                );
            }
            Err(bad_request(format!("failed to create dns records: {err}")))
        }
    }
}

/// Live availability check and DNS record preview for a server subdomain.
pub async fn check_availability(
    state: &State,
    server: &Server,
    domain_uuid: Uuid,
    raw_name: &str,
    allocation_uuid: Option<Uuid>,
    exclude_subdomain_uuid: Option<Uuid>,
) -> Result<CheckResult, anyhow::Error> {
    let name = normalize_name(raw_name);

    let Some(domain) = Domain::by_uuid_write(&state.database, domain_uuid)
        .await?
        .filter(|d| d.enabled && d.allows_server(server.egg.nest.uuid, server.egg.uuid))
    else {
        return Ok(CheckResult {
            available: false,
            reason: Some("domain is not available for this server".to_string()),
            fqdn: String::new(),
            records: Vec::new(),
        });
    };

    let fqdn = if name.is_empty() {
        String::new()
    } else {
        format!("{name}.{}", domain.domain)
    };

    let blacklist = settings(state).await?.compiled_blacklist();
    if let Err(reason) = validate_name(&name, Some(&blacklist)) {
        return Ok(CheckResult {
            available: false,
            reason: Some(reason.to_string()),
            fqdn,
            records: Vec::new(),
        });
    }

    if Subdomain::exists_by_domain_and_name(
        &state.database,
        domain.uuid,
        &name,
        exclude_subdomain_uuid,
    )
    .await?
    {
        return Ok(CheckResult {
            available: false,
            reason: Some("this subdomain is already taken".to_string()),
            fqdn,
            records: Vec::new(),
        });
    }

    if used_by_reverse_proxy(&state.database, &fqdn).await? {
        return Ok(CheckResult {
            available: false,
            reason: Some("this name is already used by a reverse proxy".to_string()),
            fqdn,
            records: Vec::new(),
        });
    }

    let preview_records = if let Some(alloc_uuid) = allocation_uuid {
        let Some(allocation) =
            ServerAllocation::by_server_uuid_uuid(&state.database, server.uuid, alloc_uuid).await?
        else {
            return Ok(CheckResult {
                available: false,
                reason: Some("allocation does not belong to this server".to_string()),
                fqdn,
                records: Vec::new(),
            });
        };

        match render_records(state, server, &domain, &name, &allocation).await {
            Ok(inputs) => to_preview_records(&inputs),
            Err(err) => {
                return Ok(CheckResult {
                    available: false,
                    reason: Some(err.to_string()),
                    fqdn,
                    records: Vec::new(),
                });
            }
        }
    } else {
        Vec::new()
    };

    Ok(CheckResult {
        available: true,
        reason: None,
        fqdn,
        records: preview_records,
    })
}

pub struct CreateOptions {
    /// Users are bound by the server's limit; admins are not.
    pub enforce_limit: bool,
    /// Users can't pick blacklisted names; admins can.
    pub enforce_blacklist: bool,
    /// Users are bound by domain nest/egg scoping; admins are not.
    pub enforce_scoping: bool,
}

pub async fn create(
    state: &State,
    server: &Server,
    domain_uuid: Uuid,
    name: &str,
    allocation_uuid: Uuid,
    options: CreateOptions,
) -> Result<Subdomain, anyhow::Error> {
    let name = normalize_name(name);
    let blacklist = if options.enforce_blacklist {
        Some(settings(state).await?.compiled_blacklist())
    } else {
        None
    };
    if let Err(reason) = validate_name(&name, blacklist.as_deref()) {
        return Err(bad_request(reason));
    }

    let domain = Domain::by_uuid_write(&state.database, domain_uuid)
        .await?
        .filter(|domain| domain.enabled)
        .ok_or_else(|| bad_request("domain not found"))?;
    if options.enforce_scoping && !domain.allows_server(server.egg.nest.uuid, server.egg.uuid) {
        return Err(bad_request("this domain is not available for this server"));
    }

    let allocation = server_allocation(state, server, allocation_uuid).await?;
    let record_inputs = render_records(state, server, &domain, &name, &allocation).await?;
    let provider = domain.provider_client(&state.database).await?;

    // Atomically enforce server limit, domain enabled status, scoping, uniqueness,
    // and reverse-proxy conflicts by reserving the subdomain row inside a
    // transaction serialized per server via a transaction-scoped advisory lock.
    let mut reserved = {
        let mut tx = state.database.write().begin().await?;

        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(server.uuid.to_string())
            .execute(&mut *tx)
            .await?;

        let locked_domain = sqlx::query_as::<_, Domain>(
            "SELECT * FROM dev_caloptreyx_subdomains_domains WHERE uuid = $1 FOR SHARE",
        )
        .bind(domain_uuid)
        .fetch_optional(&mut *tx)
        .await?
        .filter(|d| d.enabled)
        .ok_or_else(|| bad_request("domain not found"))?;

        if options.enforce_scoping
            && !locked_domain.allows_server(server.egg.nest.uuid, server.egg.uuid)
        {
            return Err(bad_request("this domain is not available for this server"));
        }

        if options.enforce_limit {
            let limit = crate::model::subdomain_limit(server)?;
            let current: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM dev_caloptreyx_subdomains_subdomains WHERE server_uuid = $1",
            )
            .bind(server.uuid)
            .fetch_one(&mut *tx)
            .await?;
            if current >= limit as i64 {
                return Err(bad_request("subdomain limit reached for this server"));
            }
        }

        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                 SELECT 1 FROM dev_caloptreyx_subdomains_subdomains
                 WHERE domain_uuid = $1 AND name = $2
             )",
        )
        .bind(locked_domain.uuid)
        .bind(&name)
        .fetch_one(&mut *tx)
        .await?;
        if exists {
            return Err(user_error(
                "this subdomain is already taken",
                StatusCode::CONFLICT,
            ));
        }

        if used_by_reverse_proxy_tx(&mut tx, &format!("{name}.{}", locked_domain.domain)).await? {
            return Err(user_error(
                "this name is already used by a reverse proxy",
                StatusCode::CONFLICT,
            ));
        }

        let row = match sqlx::query_as::<_, Subdomain>(
            "INSERT INTO dev_caloptreyx_subdomains_subdomains
                 (server_uuid, domain_uuid, allocation_uuid, name, records)
             VALUES ($1, $2, $3, $4, '[]'::jsonb) RETURNING *",
        )
        .bind(server.uuid)
        .bind(locked_domain.uuid)
        .bind(Some(allocation.uuid))
        .bind(&name)
        .fetch_one(&mut *tx)
        .await
        {
            Ok(row) => row,
            Err(err) if is_unique_violation(&err) => {
                return Err(user_error(
                    "this subdomain is already taken",
                    StatusCode::CONFLICT,
                ));
            }
            Err(err) => return Err(err.into()),
        };

        tx.commit().await?;
        row
    };

    // Perform external DNS provider calls outside any DB transaction.
    let stored_records =
        match create_records_at(&state.database, domain.uuid, &*provider, &record_inputs).await {
            Ok(records) => records,
            Err(err) => {
                if let Err(del_err) = reserved.delete(&state.database).await {
                    tracing::warn!(
                        subdomain = %reserved.uuid,
                        "failed to release reserved subdomain row after dns error: {del_err:?}"
                    );
                }
                return Err(err);
            }
        };

    if let Err(err) = reserved
        .update_records(&state.database, &stored_records)
        .await
    {
        delete_or_enqueue_cleanup(&state.database, domain.uuid, &*provider, &stored_records).await;
        if let Err(del_err) = reserved.delete(&state.database).await {
            tracing::warn!(
                subdomain = %reserved.uuid,
                "failed to clean up reserved subdomain row after db error: {del_err:?}"
            );
        }
        return Err(err.into());
    }

    Ok(reserved)
}

pub struct UpdateInput {
    pub name: Option<String>,
    pub domain_uuid: Option<Uuid>,
    pub allocation_uuid: Option<Uuid>,
}

pub struct UpdateOptions {
    pub enforce_blacklist: bool,
    pub enforce_scoping: bool,
}

/// Updates a subdomain's name, domain and/or allocation safely.
/// - When only the allocation changes, replaces DNS records in place.
/// - When the name or domain changes, creates the new DNS records first,
///   updates the database row atomically (rolling back new records on DB
///   failure), and deletes the old DNS records (enqueuing them to the cleanup
///   queue if deletion fails so nothing leaks).
pub async fn update(
    state: &State,
    server: &Server,
    subdomain: &mut Subdomain,
    input: UpdateInput,
    options: UpdateOptions,
) -> Result<(), anyhow::Error> {
    let target_name = match input.name {
        Some(raw) => normalize_name(&raw),
        None => subdomain.name.clone(),
    };
    let target_domain_uuid = input.domain_uuid.unwrap_or(subdomain.domain_uuid);
    let target_allocation_uuid = input
        .allocation_uuid
        .or(subdomain.allocation_uuid)
        .ok_or_else(|| bad_request("an allocation must be selected"))?;

    let name_changed = target_name != subdomain.name;
    let domain_changed = target_domain_uuid != subdomain.domain_uuid;
    let allocation_changed = Some(target_allocation_uuid) != subdomain.allocation_uuid;

    if !name_changed && !domain_changed && !allocation_changed {
        return Ok(());
    }

    if !name_changed && !domain_changed {
        return change_allocation(state, server, subdomain, target_allocation_uuid).await;
    }

    let blacklist = if options.enforce_blacklist {
        Some(settings(state).await?.compiled_blacklist())
    } else {
        None
    };
    if let Err(reason) = validate_name(&target_name, blacklist.as_deref()) {
        return Err(bad_request(reason));
    }

    let new_domain = Domain::by_uuid_write(&state.database, target_domain_uuid)
        .await?
        .filter(|domain| domain.enabled)
        .ok_or_else(|| bad_request("domain not found"))?;
    if options.enforce_scoping && !new_domain.allows_server(server.egg.nest.uuid, server.egg.uuid) {
        return Err(bad_request("this domain is not available for this server"));
    }

    let allocation = server_allocation(state, server, target_allocation_uuid).await?;
    let new_record_inputs =
        render_records(state, server, &new_domain, &target_name, &allocation).await?;

    // Fast pre-check before touching external DNS providers.
    if Subdomain::exists_by_domain_and_name(
        &state.database,
        new_domain.uuid,
        &target_name,
        Some(subdomain.uuid),
    )
    .await?
    {
        return Err(user_error(
            "this subdomain is already taken",
            StatusCode::CONFLICT,
        ));
    }
    let new_fqdn = format!("{target_name}.{}", new_domain.domain);
    if used_by_reverse_proxy(&state.database, &new_fqdn).await? {
        return Err(user_error(
            "this name is already used by a reverse proxy",
            StatusCode::CONFLICT,
        ));
    }

    let new_provider = new_domain.provider_client(&state.database).await?;

    // Check provider conflicts for all new record names and create the new
    // DNS records before mutating the DB row.
    let new_stored_records = create_records_at(
        &state.database,
        new_domain.uuid,
        &*new_provider,
        &new_record_inputs,
    )
    .await?;

    let old_domain_uuid = subdomain.domain_uuid;
    let old_records = subdomain.records.to_vec();

    // Update DB row atomically; roll back newly created DNS records on failure.
    let db_result: Result<(), anyhow::Error> = async {
        let mut tx = state.database.write().begin().await?;

        let locked_domain = sqlx::query_as::<_, Domain>(
            "SELECT * FROM dev_caloptreyx_subdomains_domains WHERE uuid = $1 FOR SHARE",
        )
        .bind(new_domain.uuid)
        .fetch_optional(&mut *tx)
        .await?
        .filter(|d| d.enabled)
        .ok_or_else(|| bad_request("domain not found"))?;

        if options.enforce_scoping
            && !locked_domain.allows_server(server.egg.nest.uuid, server.egg.uuid)
        {
            return Err(bad_request("this domain is not available for this server"));
        }

        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                 SELECT 1 FROM dev_caloptreyx_subdomains_subdomains
                 WHERE domain_uuid = $1 AND name = $2 AND uuid != $3
             )",
        )
        .bind(locked_domain.uuid)
        .bind(&target_name)
        .bind(subdomain.uuid)
        .fetch_one(&mut *tx)
        .await?;
        if exists {
            return Err(user_error(
                "this subdomain is already taken",
                StatusCode::CONFLICT,
            ));
        }

        if used_by_reverse_proxy_tx(&mut tx, &format!("{target_name}.{}", locked_domain.domain))
            .await?
        {
            return Err(user_error(
                "this name is already used by a reverse proxy",
                StatusCode::CONFLICT,
            ));
        }

        match sqlx::query(
            "UPDATE dev_caloptreyx_subdomains_subdomains
             SET domain_uuid = $2, allocation_uuid = $3, name = $4, records = $5
             WHERE uuid = $1",
        )
        .bind(subdomain.uuid)
        .bind(locked_domain.uuid)
        .bind(Some(allocation.uuid))
        .bind(&target_name)
        .bind(Json(&new_stored_records))
        .execute(&mut *tx)
        .await
        {
            Ok(_) => {}
            Err(err) if is_unique_violation(&err) => {
                return Err(user_error(
                    "this subdomain is already taken",
                    StatusCode::CONFLICT,
                ));
            }
            Err(err) => return Err(err.into()),
        }

        tx.commit().await?;
        Ok(())
    }
    .await;

    if let Err(err) = db_result {
        delete_or_enqueue_cleanup(
            &state.database,
            new_domain.uuid,
            &*new_provider,
            &new_stored_records,
        )
        .await;
        return Err(err);
    }

    // DB update succeeded; now delete old DNS records, enqueuing any failures
    // to the durable cleanup queue so nothing leaks.
    if !old_records.is_empty() {
        if !domain_changed {
            delete_or_enqueue_cleanup(&state.database, old_domain_uuid, &*new_provider, &old_records)
                .await;
        } else {
            match Domain::by_uuid_write(&state.database, old_domain_uuid).await {
                Ok(Some(old_domain)) => match old_domain.provider_client(&state.database).await {
                    Ok(old_provider) => {
                        delete_or_enqueue_cleanup(
                            &state.database,
                            old_domain_uuid,
                            &*old_provider,
                            &old_records,
                        )
                        .await;
                    }
                    Err(err) => {
                        tracing::warn!(
                            subdomain = %subdomain.uuid,
                            old_domain = %old_domain_uuid,
                            "failed to initialize old domain provider after rename, enqueuing cleanup: {err:?}"
                        );
                        if let Err(enqueue_err) =
                            CleanupJob::enqueue(&state.database, old_domain_uuid, &old_records)
                                .await
                        {
                            tracing::error!(
                                domain = %old_domain_uuid,
                                "failed to enqueue old dns cleanup job: {enqueue_err:?}"
                            );
                        }
                    }
                },
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(
                        subdomain = %subdomain.uuid,
                        old_domain = %old_domain_uuid,
                        "failed to load old domain after rename, enqueuing cleanup: {err:?}"
                    );
                    if let Err(enqueue_err) =
                        CleanupJob::enqueue(&state.database, old_domain_uuid, &old_records).await
                    {
                        tracing::error!(
                            domain = %old_domain_uuid,
                            "failed to enqueue old dns cleanup job: {enqueue_err:?}"
                        );
                    }
                }
            }
        }
    }

    subdomain.domain_uuid = new_domain.uuid;
    subdomain.allocation_uuid = Some(allocation.uuid);
    subdomain.name = target_name;
    subdomain.records = Json(new_stored_records);

    Ok(())
}

/// Points a subdomain at another allocation of its server, replacing its
/// DNS records.
pub async fn change_allocation(
    state: &State,
    server: &Server,
    subdomain: &mut Subdomain,
    allocation_uuid: Uuid,
) -> Result<(), anyhow::Error> {
    let allocation = server_allocation(state, server, allocation_uuid).await?;
    if subdomain.allocation_uuid == Some(allocation.uuid) {
        return Ok(());
    }

    let domain = Domain::by_uuid_write(&state.database, subdomain.domain_uuid)
        .await?
        .ok_or_else(|| bad_request("domain no longer exists"))?;

    // Render first so a broken template doesn't leave the subdomain without
    // records.
    let record_inputs = render_records(state, server, &domain, &subdomain.name, &allocation).await?;
    let provider = domain.provider_client(&state.database).await?;

    let existing_records = subdomain.records.to_vec();
    for (idx, record) in existing_records.iter().enumerate() {
        if let Err(err) = provider.delete_record(&record.id).await {
            if idx > 0
                && let Err(db_err) = subdomain
                    .update_records(&state.database, &existing_records[idx..])
                    .await
            {
                tracing::warn!(
                    subdomain = %subdomain.uuid,
                    "failed to persist remaining dns records after partial delete: {db_err:?}"
                );
            }
            return Err(user_error(
                format!("failed to delete old dns record: {err}"),
                StatusCode::BAD_GATEWAY,
            ));
        }
    }

    let stored_records =
        match create_records_at(&state.database, domain.uuid, &*provider, &record_inputs).await {
            Ok(records) => records,
            Err(err) => {
                if !existing_records.is_empty()
                    && let Err(db_err) = subdomain.update_records(&state.database, &[]).await
                {
                    tracing::warn!(
                        subdomain = %subdomain.uuid,
                        "failed to clear stale dns records after recreation failure: {db_err:?}"
                    );
                }
                return Err(err);
            }
        };

    if let Err(err) = subdomain
        .update_allocation_and_records(&state.database, Some(allocation.uuid), &stored_records)
        .await
    {
        delete_or_enqueue_cleanup(&state.database, domain.uuid, &*provider, &stored_records).await;
        return Err(err.into());
    }

    Ok(())
}

/// Normalizes TXT record content for semantic comparison across providers
/// (unwrapping quoted/split RFC 1035 character-strings when present).
pub(crate) fn normalize_txt_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if !(trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2) {
        return raw.to_string();
    }

    let bytes = trimmed.as_bytes();
    let mut i = 0;
    let mut out = Vec::with_capacity(bytes.len());
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] != b'"' {
            // Not a sequence of quoted character-strings; fall back to raw.
            return raw.to_string();
        }
        i += 1;
        let mut closed = false;
        while i < bytes.len() {
            if bytes[i] == b'"' {
                i += 1;
                closed = true;
                break;
            }
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                out.push(bytes[i + 1]);
                i += 2;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        if !closed {
            return raw.to_string();
        }
    }

    String::from_utf8_lossy(&out).into_owned()
}

/// Whether a remote provider record semantically matches an expected record.
pub(crate) fn record_matches(
    expected: &DnsRecordInput,
    remote: &ProviderRecord,
    check_proxied: bool,
) -> bool {
    if expected.record_type != remote.record_type {
        return false;
    }
    if !expected
        .name
        .trim_end_matches('.')
        .eq_ignore_ascii_case(remote.name.trim_end_matches('.'))
    {
        return false;
    }

    let content_ok = match expected.record_type {
        DnsRecordType::A | DnsRecordType::AAAA => {
            match (
                expected.content.parse::<IpAddr>(),
                remote.content.parse::<IpAddr>(),
            ) {
                (Ok(a), Ok(b)) => a == b,
                _ => expected.content == remote.content,
            }
        }
        DnsRecordType::CNAME => expected
            .content
            .trim_end_matches('.')
            .eq_ignore_ascii_case(remote.content.trim_end_matches('.')),
        DnsRecordType::SRV => {
            expected.priority == remote.priority
                && expected.weight == remote.weight
                && expected.port == remote.port
                && expected
                    .content
                    .trim_end_matches('.')
                    .eq_ignore_ascii_case(remote.content.trim_end_matches('.'))
        }
        DnsRecordType::TXT => {
            expected.content == remote.content
                || normalize_txt_value(&expected.content) == normalize_txt_value(&remote.content)
        }
    };

    if !content_ok {
        return false;
    }

    if check_proxied
        && matches!(
            expected.record_type,
            DnsRecordType::A | DnsRecordType::AAAA | DnsRecordType::CNAME
        )
        && expected.proxied != remote.proxied
    {
        return false;
    }

    true
}

/// Pure diff plan produced by `compute_sync_plan`.
#[derive(Debug, Clone)]
pub(crate) struct SyncPlan {
    pub matched: Vec<StoredRecord>,
    pub to_create: Vec<DnsRecordInput>,
    pub to_delete: Vec<String>,
}

/// Computes the minimal set of remote deletions and creations needed to bring
/// provider DNS state into sync with `expected`, without touching records the
/// subdomain never owned.
pub(crate) fn compute_sync_plan(
    expected: &[DnsRecordInput],
    stored: &[StoredRecord],
    remote: &[ProviderRecord],
    check_proxied: bool,
) -> SyncPlan {
    let mut matched = Vec::with_capacity(expected.len());
    let mut to_create = Vec::new();
    let mut matched_remote_indices = vec![false; remote.len()];

    // Step 1: Match each expected record against existing remote records,
    // preferring records whose ID is already stored in DB.
    for exp in expected {
        let best_idx = remote
            .iter()
            .enumerate()
            .find(|(idx, rem)| {
                !matched_remote_indices[*idx]
                    && stored.iter().any(|s| s.id == rem.id)
                    && record_matches(exp, rem, check_proxied)
            })
            .or_else(|| {
                remote.iter().enumerate().find(|(idx, rem)| {
                    !matched_remote_indices[*idx] && record_matches(exp, rem, check_proxied)
                })
            })
            .map(|(idx, _)| idx);

        if let Some(idx) = best_idx {
            matched_remote_indices[idx] = true;
            matched.push(StoredRecord {
                id: remote[idx].id.clone(),
                record_type: exp.record_type,
                name: exp.name.clone(),
                content: exp.content.clone(),
            });
        } else {
            to_create.push(exp.clone());
        }
    }

    // Step 2: Identify stale/drifted remote records to delete:
    // - Any stored record ID that still exists remotely but was not matched.
    // - Any unmatched remote record at a (name, record_type) that is both owned
    //   by `stored` and being recreated in `to_create` (covers manual edit/recreate
    //   at the provider where the record ID changed).
    let mut to_delete: Vec<String> = Vec::new();

    for (idx, rem) in remote.iter().enumerate() {
        if matched_remote_indices[idx] {
            continue;
        }
        let owned_by_id = stored.iter().any(|s| s.id == rem.id);
        let owned_by_name_and_recreating = stored.iter().any(|s| {
            s.record_type == rem.record_type
                && s.name
                    .trim_end_matches('.')
                    .eq_ignore_ascii_case(rem.name.trim_end_matches('.'))
        }) && to_create.iter().any(|c| {
            c.record_type == rem.record_type
                && c.name
                    .trim_end_matches('.')
                    .eq_ignore_ascii_case(rem.name.trim_end_matches('.'))
        });

        if (owned_by_id || owned_by_name_and_recreating)
            && !to_delete.iter().any(|id| id == &rem.id)
        {
            to_delete.push(rem.id.clone());
        }
    }

    SyncPlan {
        matched,
        to_create,
        to_delete,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ExecuteSyncOutcome {
    pub created: usize,
    pub deleted: usize,
    pub final_records: Vec<StoredRecord>,
}

/// Executes DNS sync/repair against a `DnsProvider` (pure of DB state so it can
/// be unit-tested directly with mock providers). On creation failure, returns
/// the error along with any newly-created records that failed rollback.
pub(crate) async fn execute_sync(
    provider: &dyn DnsProvider,
    expected: &[DnsRecordInput],
    stored: &[StoredRecord],
) -> Result<ExecuteSyncOutcome, (anyhow::Error, Vec<StoredRecord>)> {
    let mut fqdns: Vec<&str> = Vec::with_capacity(expected.len() + stored.len());
    for name in expected
        .iter()
        .map(|r| r.name.as_str())
        .chain(stored.iter().map(|r| r.name.as_str()))
    {
        if !fqdns.iter().any(|existing| existing.eq_ignore_ascii_case(name)) {
            fqdns.push(name);
        }
    }

    let remote = provider.list_records(&fqdns).await.map_err(|err| {
        (
            user_error(
                format!("failed to list dns records: {err}"),
                StatusCode::BAD_GATEWAY,
            ),
            Vec::new(),
        )
    })?;

    let plan = compute_sync_plan(expected, stored, &remote, provider.supports_proxy());

    let mut deleted = 0usize;
    for id in &plan.to_delete {
        provider.delete_record(id).await.map_err(|err| {
            (
                user_error(
                    format!("failed to delete drifted dns record: {err}"),
                    StatusCode::BAD_GATEWAY,
                ),
                Vec::new(),
            )
        })?;
        deleted += 1;
    }

    let newly_created = match create_dns_records_checked(provider, &plan.to_create).await {
        Ok(records) => records,
        Err((err, unrolled)) => {
            return Err((
                user_error(
                    format!("failed to create missing dns record: {err}"),
                    StatusCode::BAD_GATEWAY,
                ),
                unrolled,
            ));
        }
    };
    let created = newly_created.len();

    let mut final_records = plan.matched;
    final_records.extend(newly_created);

    Ok(ExecuteSyncOutcome {
        created,
        deleted,
        final_records,
    })
}

/// API response for DNS sync/repair.
#[derive(ToSchema, Serialize)]
pub struct SyncResult {
    pub status: &'static str,
    pub created: usize,
    pub deleted: usize,
    pub records: Vec<ApiStoredRecord>,
}

/// Verifies and repairs the DNS records for a subdomain against its current
/// allocation and server record templates.
pub async fn sync(
    state: &State,
    server: &Server,
    subdomain: &mut Subdomain,
) -> Result<SyncResult, anyhow::Error> {
    let allocation_uuid = subdomain
        .allocation_uuid
        .ok_or_else(|| bad_request("subdomain has no allocation assigned"))?;
    let allocation = server_allocation(state, server, allocation_uuid).await?;
    let domain = Domain::by_uuid_write(&state.database, subdomain.domain_uuid)
        .await?
        .ok_or_else(|| bad_request("domain no longer exists"))?;

    let expected = render_records(state, server, &domain, &subdomain.name, &allocation).await?;
    let provider = domain.provider_client(&state.database).await?;
    let outcome = match execute_sync(&*provider, &expected, &subdomain.records).await {
        Ok(outcome) => outcome,
        Err((err, unrolled)) => {
            if !unrolled.is_empty()
                && let Err(enqueue_err) =
                    CleanupJob::enqueue(&state.database, domain.uuid, &unrolled).await
            {
                tracing::error!(
                    domain = %domain.uuid,
                    count = unrolled.len(),
                    "failed to enqueue sync rollback dns cleanup job: {enqueue_err:?}"
                );
            }
            return Err(err);
        }
    };

    let db_changed = *subdomain.records != outcome.final_records;
    if db_changed {
        subdomain
            .update_records(&state.database, &outcome.final_records)
            .await?;
    }

    let status = if outcome.created > 0 || outcome.deleted > 0 {
        "repaired"
    } else {
        "in_sync"
    };

    let records = outcome
        .final_records
        .iter()
        .map(|r| ApiStoredRecord {
            record_type: r.record_type,
            name: r.name.clone(),
            content: r.content.clone(),
        })
        .collect();

    Ok(SyncResult {
        status,
        created: outcome.created,
        deleted: outcome.deleted,
        records,
    })
}

/// Deletes the DNS records and the subdomain. Without `force`, a failing
/// provider persists any already-deleted progress and aborts with a 502 so an
/// admin can retry cleanly or force-delete.
pub async fn delete(
    state: &State,
    subdomain: &mut Subdomain,
    force: bool,
) -> Result<(), anyhow::Error> {
    if let Some(domain) = Domain::by_uuid_write(&state.database, subdomain.domain_uuid).await? {
        match domain.provider_client(&state.database).await {
            Ok(provider) => {
                let existing_records = subdomain.records.to_vec();
                for (idx, record) in existing_records.iter().enumerate() {
                    if let Err(err) = provider.delete_record(&record.id).await {
                        if !force {
                            if idx > 0
                                && let Err(db_err) = subdomain
                                    .update_records(&state.database, &existing_records[idx..])
                                    .await
                            {
                                tracing::warn!(
                                    subdomain = %subdomain.uuid,
                                    "failed to persist remaining dns records after partial delete: {db_err:?}"
                                );
                            }
                            return Err(user_error(
                                format!("failed to delete dns record: {err}"),
                                StatusCode::BAD_GATEWAY,
                            ));
                        }
                        tracing::warn!(
                            subdomain = %subdomain.name,
                            record = %record.id,
                            "force-deleting subdomain despite dns record failure: {err:?}"
                        );
                    }
                }
            }
            Err(err) if !force => {
                return Err(user_error(
                    format!("failed to initialize dns provider: {err}"),
                    StatusCode::BAD_GATEWAY,
                ));
            }
            Err(err) => tracing::warn!(
                subdomain = %subdomain.name,
                "force-deleting subdomain despite provider failure: {err:?}"
            ),
        }
    }

    subdomain.delete(&state.database).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct MockProvider {
        supports_proxy: bool,
        records: Mutex<Vec<ProviderRecord>>,
        fail_create_names: Vec<String>,
        fail_delete_ids: Vec<String>,
        next_id: Mutex<usize>,
    }

    impl MockProvider {
        fn new(initial: Vec<ProviderRecord>) -> Self {
            Self {
                supports_proxy: true,
                records: Mutex::new(initial),
                fail_create_names: Vec::new(),
                fail_delete_ids: Vec::new(),
                next_id: Mutex::new(100),
            }
        }

        fn snapshot(&self) -> Vec<ProviderRecord> {
            self.records.lock().unwrap().clone()
        }
    }

    #[async_trait::async_trait]
    impl DnsProvider for MockProvider {
        fn supports_proxy(&self) -> bool {
            self.supports_proxy
        }

        async fn verify(&self) -> anyhow::Result<String> {
            Ok("example.com".to_string())
        }

        async fn name_in_use(&self, fqdn: &str) -> anyhow::Result<bool> {
            Ok(self
                .records
                .lock()
                .unwrap()
                .iter()
                .any(|r| r.name.eq_ignore_ascii_case(fqdn)))
        }

        async fn list_records(&self, fqdns: &[&str]) -> anyhow::Result<Vec<ProviderRecord>> {
            Ok(self
                .records
                .lock()
                .unwrap()
                .iter()
                .filter(|r| fqdns.iter().any(|f| f.eq_ignore_ascii_case(&r.name)))
                .cloned()
                .collect())
        }

        async fn create_record(&self, record: &DnsRecordInput) -> anyhow::Result<StoredRecord> {
            if self
                .fail_create_names
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&record.name))
            {
                anyhow::bail!("simulated create failure for {}", record.name);
            }
            let mut next = self.next_id.lock().unwrap();
            let id = format!("rec-{}", *next);
            *next += 1;

            self.records.lock().unwrap().push(ProviderRecord {
                id: id.clone(),
                record_type: record.record_type,
                name: record.name.clone(),
                content: record.content.clone(),
                priority: record.priority,
                weight: record.weight,
                port: record.port,
                proxied: record.proxied,
            });

            Ok(StoredRecord {
                id,
                record_type: record.record_type,
                name: record.name.clone(),
                content: record.content.clone(),
            })
        }

        async fn delete_record(&self, id: &str) -> anyhow::Result<()> {
            if self.fail_delete_ids.iter().any(|bad| bad == id) {
                anyhow::bail!("simulated delete failure for {id}");
            }
            self.records.lock().unwrap().retain(|r| r.id != id);
            Ok(())
        }
    }

    fn sample_a(name: &str, ip: &str, proxied: bool) -> DnsRecordInput {
        DnsRecordInput {
            record_type: DnsRecordType::A,
            name: name.to_string(),
            content: ip.to_string(),
            ttl: 0,
            proxied,
            priority: 0,
            weight: 0,
            port: 0,
        }
    }

    fn sample_srv(name: &str, target: &str, port: u16) -> DnsRecordInput {
        DnsRecordInput {
            record_type: DnsRecordType::SRV,
            name: name.to_string(),
            content: target.to_string(),
            ttl: 0,
            proxied: false,
            priority: 0,
            weight: 5,
            port,
        }
    }

    #[test]
    fn subdomain_name_regex() {
        for valid in ["a", "mc", "my-server", "0", "a-b-c", &"x".repeat(63), "s1a2b3"] {
            assert!(NAME_REGEX.is_match(valid), "{valid} should be valid");
        }

        for invalid in ["", "-a", "a-", "-", &"x".repeat(64), "a_b", "A", "a b", "a.b", "ä"] {
            assert!(!NAME_REGEX.is_match(invalid), "{invalid} should be invalid");
        }
    }

    #[test]
    fn normalize_and_validate_name_checks_syntax_and_blacklist() {
        assert_eq!(normalize_name("  Play-01  "), "play-01");

        let settings = ExtensionSettingsData::default();
        let blacklist = settings.compiled_blacklist();

        assert!(validate_name("play", Some(&blacklist)).is_ok());
        assert!(validate_name("www", Some(&blacklist)).is_err());
        assert!(validate_name("admin", Some(&blacklist)).is_err());
        // Admin bypass when blacklist is None
        assert!(validate_name("www", None).is_ok());
        // Syntax still rejected even without blacklist
        assert!(validate_name("-bad", None).is_err());
        assert!(validate_name("bad_name", None).is_err());
    }

    #[test]
    fn to_preview_records_formats_address_and_srv() {
        let inputs = vec![
            sample_a("play.example.com", "203.0.113.10", true),
            sample_srv("_minecraft._tcp.play.example.com", "play.example.com", 25565),
        ];
        let previews = to_preview_records(&inputs);
        assert_eq!(previews.len(), 2);

        assert_eq!(previews[0].record_type, DnsRecordType::A);
        assert_eq!(previews[0].name, "play.example.com");
        assert_eq!(previews[0].content, "203.0.113.10");
        assert!(previews[0].proxied);
        assert_eq!(previews[0].port, None);

        assert_eq!(previews[1].record_type, DnsRecordType::SRV);
        assert_eq!(previews[1].name, "_minecraft._tcp.play.example.com");
        assert_eq!(previews[1].content, "0 5 25565 play.example.com");
        assert_eq!(previews[1].priority, Some(0));
        assert_eq!(previews[1].weight, Some(5));
        assert_eq!(previews[1].port, Some(25565));
    }

    #[tokio::test]
    async fn ensure_names_free_returns_conflict_when_provider_has_record() {
        let provider = MockProvider::new(vec![ProviderRecord {
            id: "existing-1".to_string(),
            record_type: DnsRecordType::A,
            name: "taken.example.com".to_string(),
            content: "198.51.100.1".to_string(),
            priority: 0,
            weight: 0,
            port: 0,
            proxied: false,
        }]);

        let ok_inputs = vec![sample_a("free.example.com", "203.0.113.10", false)];
        assert!(ensure_names_free(&provider, &ok_inputs).await.is_ok());

        let conflict_inputs = vec![
            sample_a("TAKEN.example.com", "203.0.113.10", false),
            sample_srv("_minecraft._tcp.taken.example.com", "taken.example.com", 25565),
        ];
        let err = ensure_names_free(&provider, &conflict_inputs)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("already has dns records"));
    }

    #[tokio::test]
    async fn create_dns_records_checked_rolls_back_and_reports_unrolled_failures() {
        let mut provider = MockProvider::new(Vec::new());
        provider.fail_create_names = vec!["_minecraft._tcp.mc.example.com".to_string()];

        let inputs = vec![
            sample_a("mc.example.com", "203.0.113.10", false),
            sample_srv("_minecraft._tcp.mc.example.com", "mc.example.com", 25565),
        ];

        // First record created (rec-100), second fails -> rec-100 rolled back cleanly
        let (err, unrolled) = create_dns_records_checked(&provider, &inputs)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("simulated create failure"));
        assert!(unrolled.is_empty());
        assert!(provider.snapshot().is_empty());

        // Now simulate delete failure during rollback -> unrolled contains the leaked record
        provider.fail_delete_ids = vec!["rec-101".to_string()];
        let (_err, unrolled) = create_dns_records_checked(&provider, &inputs)
            .await
            .unwrap_err();
        assert_eq!(unrolled.len(), 1);
        assert_eq!(unrolled[0].id, "rec-101");
    }

    #[tokio::test]
    async fn delete_records_collect_failed_returns_only_failed_records() {
        let mut provider = MockProvider::new(vec![
            ProviderRecord {
                id: "id-1".to_string(),
                record_type: DnsRecordType::A,
                name: "old.example.com".to_string(),
                content: "203.0.113.10".to_string(),
                priority: 0,
                weight: 0,
                port: 0,
                proxied: false,
            },
            ProviderRecord {
                id: "id-2".to_string(),
                record_type: DnsRecordType::SRV,
                name: "_minecraft._tcp.old.example.com".to_string(),
                content: "old.example.com".to_string(),
                priority: 0,
                weight: 5,
                port: 25565,
                proxied: false,
            },
        ]);
        provider.fail_delete_ids = vec!["id-2".to_string()];

        let stored = vec![
            StoredRecord {
                id: "id-1".to_string(),
                record_type: DnsRecordType::A,
                name: "old.example.com".to_string(),
                content: "203.0.113.10".to_string(),
            },
            StoredRecord {
                id: "id-2".to_string(),
                record_type: DnsRecordType::SRV,
                name: "_minecraft._tcp.old.example.com".to_string(),
                content: "old.example.com".to_string(),
            },
        ];

        let failed = delete_records_collect_failed(&provider, &stored).await;
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].id, "id-2");
        assert_eq!(provider.snapshot().len(), 1);
        assert_eq!(provider.snapshot()[0].id, "id-2");
    }

    #[test]
    fn normalize_txt_value_and_record_matches_handle_provider_normalization() {
        assert_eq!(normalize_txt_value("plain"), "plain");
        assert_eq!(normalize_txt_value("\"quoted\""), "quoted");
        assert_eq!(normalize_txt_value("\"chunk1\" \"chunk2\""), "chunk1chunk2");
        assert_eq!(normalize_txt_value("\"say \\\"hi\\\"\""), "say \"hi\"");

        let ipv6_exp = DnsRecordInput {
            record_type: DnsRecordType::AAAA,
            name: "mc.example.com".to_string(),
            content: "2001:db8::1".to_string(),
            ttl: 0,
            proxied: true,
            priority: 0,
            weight: 0,
            port: 0,
        };
        let ipv6_rem = ProviderRecord {
            id: "1".to_string(),
            record_type: DnsRecordType::AAAA,
            name: "MC.example.com.".to_string(),
            content: "2001:0db8:0000:0000:0000:0000:0000:0001".to_string(),
            priority: 0,
            weight: 0,
            port: 0,
            proxied: false,
        };
        assert!(!record_matches(&ipv6_exp, &ipv6_rem, true)); // proxied differs
        assert!(record_matches(&ipv6_exp, &ipv6_rem, false)); // bunny/powerdns ignore proxied

        let txt_exp = DnsRecordInput {
            record_type: DnsRecordType::TXT,
            name: "_verify.mc.example.com".to_string(),
            content: "hello world".to_string(),
            ttl: 0,
            proxied: false,
            priority: 0,
            weight: 0,
            port: 0,
        };
        let txt_rem = ProviderRecord {
            id: "2".to_string(),
            record_type: DnsRecordType::TXT,
            name: "_verify.mc.example.com".to_string(),
            content: "\"hello\" \" world\"".to_string(),
            priority: 0,
            weight: 0,
            port: 0,
            proxied: false,
        };
        assert!(record_matches(&txt_exp, &txt_rem, true));
    }

    #[test]
    fn compute_sync_plan_detects_in_sync_missing_drifted_and_preserves_foreign() {
        let expected = vec![
            sample_a("mc.example.com", "203.0.113.10", false),
            sample_srv("_minecraft._tcp.mc.example.com", "mc.example.com", 25565),
        ];
        let stored = vec![
            StoredRecord {
                id: "id-a".to_string(),
                record_type: DnsRecordType::A,
                name: "mc.example.com".to_string(),
                content: "203.0.113.10".to_string(),
            },
            StoredRecord {
                id: "id-srv".to_string(),
                record_type: DnsRecordType::SRV,
                name: "_minecraft._tcp.mc.example.com".to_string(),
                content: "mc.example.com".to_string(),
            },
        ];

        // Case 1: Fully in sync
        let remote_ok = vec![
            ProviderRecord {
                id: "id-a".to_string(),
                record_type: DnsRecordType::A,
                name: "mc.example.com".to_string(),
                content: "203.0.113.10".to_string(),
                priority: 0,
                weight: 0,
                port: 0,
                proxied: false,
            },
            ProviderRecord {
                id: "id-srv".to_string(),
                record_type: DnsRecordType::SRV,
                name: "_minecraft._tcp.mc.example.com".to_string(),
                content: "mc.example.com".to_string(),
                priority: 0,
                weight: 5,
                port: 25565,
                proxied: false,
            },
        ];
        let plan = compute_sync_plan(&expected, &stored, &remote_ok, true);
        assert_eq!(plan.matched.len(), 2);
        assert!(plan.to_create.is_empty());
        assert!(plan.to_delete.is_empty());

        // Case 2: A record drifted IP, SRV record missing, plus an unrelated foreign TXT record
        let remote_drifted = vec![
            ProviderRecord {
                id: "id-a".to_string(),
                record_type: DnsRecordType::A,
                name: "mc.example.com".to_string(),
                content: "198.51.100.99".to_string(), // drifted
                priority: 0,
                weight: 0,
                port: 0,
                proxied: false,
            },
            ProviderRecord {
                id: "foreign-txt".to_string(),
                record_type: DnsRecordType::TXT,
                name: "mc.example.com".to_string(),
                content: "owner-verification".to_string(),
                priority: 0,
                weight: 0,
                port: 0,
                proxied: false,
            },
        ];
        let plan = compute_sync_plan(&expected, &stored, &remote_drifted, true);
        assert!(plan.matched.is_empty());
        assert_eq!(plan.to_delete, vec!["id-a".to_string()]); // foreign-txt untouched!
        assert_eq!(plan.to_create.len(), 2);
    }

    #[tokio::test]
    async fn execute_sync_repairs_drift_and_is_idempotent() {
        let provider = MockProvider::new(vec![ProviderRecord {
            id: "old-a".to_string(),
            record_type: DnsRecordType::A,
            name: "mc.example.com".to_string(),
            content: "198.51.100.5".to_string(), // drifted IP
            priority: 0,
            weight: 0,
            port: 0,
            proxied: false,
        }]);

        let expected = vec![
            sample_a("mc.example.com", "203.0.113.10", false),
            sample_srv("_minecraft._tcp.mc.example.com", "mc.example.com", 25565),
        ];
        let stored = vec![StoredRecord {
            id: "old-a".to_string(),
            record_type: DnsRecordType::A,
            name: "mc.example.com".to_string(),
            content: "203.0.113.10".to_string(),
        }];

        let first = execute_sync(&provider, &expected, &stored).await.unwrap();
        assert_eq!(first.deleted, 1);
        assert_eq!(first.created, 2);
        assert_eq!(first.final_records.len(), 2);

        // Second sync with updated stored records must be a complete no-op
        let second = execute_sync(&provider, &expected, &first.final_records)
            .await
            .unwrap();
        assert_eq!(second.deleted, 0);
        assert_eq!(second.created, 0);
        assert_eq!(second.final_records, first.final_records);
    }
}
