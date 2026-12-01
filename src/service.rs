//! Subdomain operations shared by the server and admin routes.
use crate::{
    db::{Domain, Subdomain, is_unique_violation},
    providers::{DnsProvider, DnsRecordInput, StoredRecord},
    records,
    settings::ExtensionSettingsData,
};
use axum::http::StatusCode;
use shared::{
    State,
    models::{server::Server, server_allocation::ServerAllocation},
    response::DisplayError,
};
use std::sync::LazyLock;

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

/// Best-effort rollback of DNS records that were created before a subsequent
/// failure.
async fn rollback_dns_records(provider: &dyn DnsProvider, created: &[StoredRecord]) {
    for stored in created {
        if let Err(err) = provider.delete_record(&stored.id).await {
            tracing::warn!(
                record = %stored.id,
                "failed to roll back dns record: {err:?}"
            );
        }
    }
}

/// Creates records sequentially; on failure deletes what was already created
/// (best effort) and propagates the provider error.
async fn create_dns_records(
    provider: &dyn DnsProvider,
    records: &[DnsRecordInput],
) -> Result<Vec<StoredRecord>, anyhow::Error> {
    let mut created = Vec::with_capacity(records.len());

    for record in records {
        match provider.create_record(record).await {
            Ok(stored) => created.push(stored),
            Err(err) => {
                rollback_dns_records(provider, &created).await;
                return Err(err);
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

/// Number of Reverse Proxy Manager proxies created on a managed domain.
pub async fn reverse_proxies_on_domain(
    state: &State,
    domain_uuid: uuid::Uuid,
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
    domain_uuid: uuid::Uuid,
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
    allocation_uuid: uuid::Uuid,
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
            .records_for(server.egg.uuid, server.nest.uuid),
        &vars,
        &target,
    )
    .map_err(|err| bad_request(err.to_string()))
}

/// Refuses names that already have records at the provider: the extension
/// only manages names it owns outright, so it never adds round-robin records
/// to someone else's name and never deletes records it did not create.
async fn ensure_names_free(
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
    provider: &dyn DnsProvider,
    record_inputs: &[DnsRecordInput],
) -> Result<Vec<StoredRecord>, anyhow::Error> {
    ensure_names_free(provider, record_inputs).await?;
    create_dns_records(provider, record_inputs)
        .await
        .map_err(|err| bad_request(format!("failed to create dns records: {err}")))
}

pub struct CreateOptions {
    /// Users are bound by the server's limit; admins are not.
    pub enforce_limit: bool,
    /// Users can't pick blacklisted names; admins can.
    pub enforce_blacklist: bool,
}

pub async fn create(
    state: &State,
    server: &Server,
    domain_uuid: uuid::Uuid,
    name: &str,
    allocation_uuid: uuid::Uuid,
    options: CreateOptions,
) -> Result<Subdomain, anyhow::Error> {
    let name = name.trim().to_lowercase();
    if !NAME_REGEX.is_match(&name) {
        return Err(bad_request(
            "subdomain name must be 1-63 characters of lowercase letters, numbers and dashes, and may not start or end with a dash",
        ));
    }

    if options.enforce_blacklist
        && settings(state)
            .await?
            .compiled_blacklist()
            .iter()
            .any(|pattern| pattern.is_match(&name))
    {
        return Err(bad_request("this subdomain name is not allowed"));
    }

    let domain = Domain::by_uuid_write(&state.database, domain_uuid)
        .await?
        .filter(|domain| domain.enabled)
        .ok_or_else(|| bad_request("domain not found"))?;
    let allocation = server_allocation(state, server, allocation_uuid).await?;
    let record_inputs = render_records(state, server, &domain, &name, &allocation).await?;
    let provider = domain.provider_client(&state.database).await?;

    // Atomically enforce server limit, domain enabled status, uniqueness, and
    // reverse-proxy conflicts by reserving the subdomain row inside a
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
    let stored_records = match create_records_at(&*provider, &record_inputs).await {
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
        rollback_dns_records(&*provider, &stored_records).await;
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

/// Points a subdomain at another allocation of its server, replacing its
/// DNS records.
pub async fn change_allocation(
    state: &State,
    server: &Server,
    subdomain: &mut Subdomain,
    allocation_uuid: uuid::Uuid,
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

    let stored_records = match create_records_at(&*provider, &record_inputs).await {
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
        rollback_dns_records(&*provider, &stored_records).await;
        return Err(err.into());
    }

    Ok(())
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
    use super::NAME_REGEX;

    #[test]
    fn subdomain_name_regex() {
        for valid in ["a", "mc", "my-server", "0", "a-b-c", &"x".repeat(63), "s1a2b3"] {
            assert!(NAME_REGEX.is_match(valid), "{valid} should be valid");
        }

        for invalid in ["", "-a", "a-", "-", &"x".repeat(64), "a_b", "A", "a b", "a.b", "ä"] {
            assert!(!NAME_REGEX.is_match(invalid), "{invalid} should be invalid");
        }
    }
}
