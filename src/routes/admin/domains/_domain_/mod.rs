use super::State;
use axum::{
    extract::{Path, Request},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};
use shared::{GetState, models::user::GetPermissionManager, response::ApiResponse};
use utoipa_axum::{router::OpenApiRouter, routes};

mod verify;

pub type GetDomain = shared::extract::ConsumingExtension<crate::db::Domain>;

pub async fn auth(
    state: GetState,
    permissions: GetPermissionManager,
    Path(domain): Path<Vec<String>>,
    mut req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    if let Err(err) = permissions
        .has_admin_permission("subdomains.read")
        .or_else(|_| permissions.has_admin_permission("subdomains.manage"))
    {
        return Ok(err.into_response());
    }

    let domain = match domain.first().map(|s| s.parse::<uuid::Uuid>()) {
        Some(Ok(uuid)) => uuid,
        _ => {
            return Ok(ApiResponse::error("invalid domain uuid")
                .with_status(StatusCode::BAD_REQUEST)
                .into_response());
        }
    };

    let domain = match crate::db::Domain::by_uuid_write(&state.database, domain).await {
        Ok(Some(domain)) => domain,
        Ok(None) => {
            return Ok(ApiResponse::error("domain not found")
                .with_status(StatusCode::NOT_FOUND)
                .into_response());
        }
        Err(err) => return Ok(ApiResponse::from(err).into_response()),
    };

    req.extensions_mut().insert(domain);

    Ok(next.run(req).await)
}

mod patch {
    use crate::{
        db::{ApiDomain, CleanupJob, Domain, Subdomain, is_unique_violation_anyhow},
        providers::{domain_in_zone, normalize_and_validate_domain},
    };
    use axum::http::StatusCode;
    use garde::Validate;
    use serde::{Deserialize, Serialize};
    use shared::{
        ApiError, GetState,
        models::{admin_activity::GetAdminActivityLogger, user::GetPermissionManager},
        response::{ApiResponse, ApiResponseResult},
    };
    use utoipa::ToSchema;

    use super::GetDomain;

    #[derive(ToSchema, Validate, Deserialize)]
    pub struct Payload {
        #[garde(length(chars, min = 1, max = 255))]
        #[schema(min_length = 1, max_length = 255)]
        #[serde(default)]
        domain: Option<String>,
        #[garde(length(chars, min = 1, max = 31))]
        #[schema(min_length = 1, max_length = 31)]
        #[serde(default)]
        provider: Option<String>,
        #[garde(length(chars, min = 1, max = 255))]
        #[schema(min_length = 1, max_length = 255)]
        #[serde(default)]
        zone_id: Option<String>,
        #[garde(length(chars, min = 1, max = 1024))]
        #[schema(min_length = 1, max_length = 1024)]
        #[serde(default)]
        credential: Option<String>,
        #[garde(skip)]
        #[serde(default)]
        enabled: Option<bool>,
        #[garde(length(max = 200))]
        #[serde(default)]
        allowed_nest_uuids: Option<Vec<uuid::Uuid>>,
        #[garde(length(max = 200))]
        #[serde(default)]
        allowed_egg_uuids: Option<Vec<uuid::Uuid>>,
    }

    #[derive(ToSchema, Serialize)]
    struct Response {
        domain: ApiDomain,
    }

    #[utoipa::path(patch, path = "/", responses(
        (status = OK, body = inline(Response)),
        (status = BAD_REQUEST, body = ApiError),
        (status = UNAUTHORIZED, body = ApiError),
        (status = NOT_FOUND, body = ApiError),
        (status = CONFLICT, body = ApiError),
    ), params(
        (
            "domain" = uuid::Uuid,
            description = "The domain ID",
            example = "123e4567-e89b-12d3-a456-426614174000",
        ),
    ), request_body = inline(Payload))]
    pub async fn route(
        state: GetState,
        permissions: GetPermissionManager,
        activity_logger: GetAdminActivityLogger,
        mut domain: GetDomain,
        shared::Payload(data): shared::Payload<Payload>,
    ) -> ApiResponseResult {
        permissions.has_admin_permission("subdomains.manage")?;

        if let Err(errors) = shared::utils::validate_data(&data) {
            return ApiResponse::new_serialized(ApiError::new_strings_value(errors))
                .with_status(StatusCode::BAD_REQUEST)
                .ok();
        }

        let new_domain = match data.domain.as_deref() {
            Some(raw) => match normalize_and_validate_domain(raw) {
                Ok(normalized) => Some(normalized),
                Err(err) => {
                    return ApiResponse::error(err)
                        .with_status(StatusCode::BAD_REQUEST)
                        .ok();
                }
            },
            None => None,
        };
        let new_provider = data.provider.as_deref().map(|p| p.trim().to_lowercase());
        if let Some(ref p) = new_provider
            && p.is_empty()
        {
            return ApiResponse::error("provider must not be empty")
                .with_status(StatusCode::BAD_REQUEST)
                .ok();
        }
        let new_zone_id = data.zone_id.as_deref().map(|z| z.trim().to_string());
        if let Some(ref z) = new_zone_id
            && z.is_empty()
        {
            return ApiResponse::error("zone_id must not be empty")
                .with_status(StatusCode::BAD_REQUEST)
                .ok();
        }
        let new_credential = data.credential.as_deref().map(|c| c.trim().to_string());
        if let Some(ref c) = new_credential
            && c.is_empty()
        {
            return ApiResponse::error("credential must not be empty")
                .with_status(StatusCode::BAD_REQUEST)
                .ok();
        }

        let effective_domain = new_domain
            .clone()
            .unwrap_or_else(|| domain.domain.clone());
        let provider = new_provider
            .clone()
            .unwrap_or_else(|| domain.provider.clone());
        let zone_id = new_zone_id
            .clone()
            .unwrap_or_else(|| domain.zone_id.clone());

        let domain_changed = effective_domain != domain.domain;
        let provider_changed = provider != domain.provider;
        let zone_id_changed = zone_id != domain.zone_id;

        if domain_changed || provider_changed || zone_id_changed {
            let subdomain_count = Subdomain::count_by_domain_uuid(&state.database, domain.uuid).await?;
            let proxy_count = crate::service::reverse_proxies_on_domain(&state, domain.uuid).await?;
            let proxy_cleanup_count =
                crate::service::reverse_proxy_cleanups_on_domain(&state, domain.uuid).await?;
            let cleanup_count = CleanupJob::count_by_domain_uuid(&state.database, domain.uuid).await?;

            if subdomain_count > 0 || proxy_count > 0 || proxy_cleanup_count > 0 || cleanup_count > 0
            {
                return ApiResponse::error(
                    "cannot change domain, provider or zone while subdomains, reverse proxies or pending DNS cleanups exist on this domain",
                )
                .with_status(StatusCode::CONFLICT)
                .ok();
            }
        }

        if domain_changed
            && Domain::by_domain(&state.database, &effective_domain)
                .await?
                .is_some()
        {
            return ApiResponse::error("a domain with this name already exists")
                .with_status(StatusCode::CONFLICT)
                .ok();
        }

        // Re-verify the zone whenever domain, provider, zone_id, or credential changes.
        if domain_changed || provider_changed || zone_id_changed || new_credential.is_some() {
            let credential = match &new_credential {
                Some(credential) => credential.clone(),
                None => match state.database.decrypt_base64(&domain.credential).await {
                    Ok(credential) => credential.to_string(),
                    Err(err) => return ApiResponse::from(err).ok(),
                },
            };

            let client = match crate::providers::build(&provider, &zone_id, &credential) {
                Ok(client) => client,
                Err(err) => {
                    return ApiResponse::error(err.to_string())
                        .with_status(StatusCode::BAD_REQUEST)
                        .ok();
                }
            };
            let zone_name = match client.verify().await {
                Ok(zone_name) => zone_name,
                Err(err) => {
                    return ApiResponse::error(format!("failed to verify zone: {err}"))
                        .with_status(StatusCode::BAD_REQUEST)
                        .ok();
                }
            };
            if !domain_in_zone(&effective_domain, &zone_name) {
                return ApiResponse::error(format!(
                    "domain `{effective_domain}` is not within verified zone `{zone_name}`"
                ))
                .with_status(StatusCode::BAD_REQUEST)
                .ok();
            }
        }

        let credential_provided = new_credential.is_some();
        if let Err(err) = domain
            .update(
                &state.database,
                domain_changed.then_some(effective_domain.as_str()),
                provider_changed.then_some(provider.as_str()),
                zone_id_changed.then_some(zone_id.as_str()),
                new_credential.as_deref(),
                data.enabled,
                data.allowed_nest_uuids.as_deref(),
                data.allowed_egg_uuids.as_deref(),
            )
            .await
        {
            if is_unique_violation_anyhow(&err) {
                return ApiResponse::error("a domain with this name already exists")
                    .with_status(StatusCode::CONFLICT)
                    .ok();
            }
            return ApiResponse::from(err).ok();
        }

        let subdomain_count = Subdomain::count_by_domain_uuid(&state.database, domain.uuid).await?;

        activity_logger
            .log(
                "subdomains:domain.update",
                serde_json::json!({
                    "uuid": domain.uuid,
                    "domain": domain.domain,
                    "provider": domain.provider,
                    "zone_id": domain.zone_id,
                    "enabled": domain.enabled,
                    "allowed_nest_uuids": domain.allowed_nest_uuids,
                    "allowed_egg_uuids": domain.allowed_egg_uuids,
                    "credential_changed": credential_provided,
                }),
            )
            .await;

        ApiResponse::new_serialized(Response {
            domain: domain.0.into_api(subdomain_count),
        })
        .ok()
    }
}

mod delete {
    use crate::db::{Subdomain, is_foreign_key_violation};
    use axum::{extract::Query, http::StatusCode};
    use serde::{Deserialize, Serialize};
    use shared::{
        ApiError, GetState,
        models::{admin_activity::GetAdminActivityLogger, user::GetPermissionManager},
        response::{ApiResponse, ApiResponseResult},
    };
    use utoipa::ToSchema;

    use super::GetDomain;

    #[derive(ToSchema, Deserialize)]
    pub struct Params {
        /// Also delete all subdomains under this domain.
        #[serde(default)]
        force: bool,
    }

    #[derive(ToSchema, Serialize)]
    struct Response {}

    #[derive(ToSchema, Serialize)]
    struct ConflictResponse {
        errors: Vec<String>,
        reason: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        subdomain_count: Option<i64>,
    }

    fn conflict(message: String, reason: &'static str, subdomain_count: Option<i64>) -> ApiResponseResult {
        ApiResponse::new_serialized(ConflictResponse {
            errors: vec![message],
            reason,
            subdomain_count,
        })
        .with_status(StatusCode::CONFLICT)
        .ok()
    }

    #[utoipa::path(delete, path = "/", responses(
        (status = OK, body = inline(Response)),
        (status = UNAUTHORIZED, body = ApiError),
        (status = NOT_FOUND, body = ApiError),
        (status = CONFLICT, body = inline(ConflictResponse)),
    ), params(
        (
            "domain" = uuid::Uuid,
            description = "The domain ID",
            example = "123e4567-e89b-12d3-a456-426614174000",
        ),
        (
            "force" = Option<bool>, Query,
            description = "Delete all subdomains under this domain",
        ),
    ))]
    pub async fn route(
        state: GetState,
        permissions: GetPermissionManager,
        activity_logger: GetAdminActivityLogger,
        mut domain: GetDomain,
        Query(params): Query<Params>,
    ) -> ApiResponseResult {
        permissions.has_admin_permission("subdomains.manage")?;

        // Proxies keep DNS records on this domain that only the Reverse Proxy
        // Manager can clean up - force doesn't cover them.
        let proxy_count = crate::service::reverse_proxies_on_domain(&state, domain.uuid).await?;
        if proxy_count > 0 {
            return conflict(
                format!(
                    "{proxy_count} reverse prox{} still use this domain, delete them in the Reverse Proxy Manager first",
                    if proxy_count == 1 { "y" } else { "ies" }
                ),
                "reverse_proxies",
                None,
            );
        }

        let proxy_cleanup_count =
            crate::service::reverse_proxy_cleanups_on_domain(&state, domain.uuid).await?;
        if proxy_cleanup_count > 0 {
            return conflict(
                format!(
                    "{proxy_cleanup_count} pending reverse proxy DNS cleanup(s) still reference this domain, try again once they complete"
                ),
                "reverse_proxy_cleanup",
                None,
            );
        }

        let subdomain_count = Subdomain::count_by_domain_uuid(&state.database, domain.uuid).await?;
        if subdomain_count > 0 && !params.force {
            return conflict(
                format!(
                    "domain still has {subdomain_count} subdomain(s), pass force to delete them"
                ),
                "subdomains",
                Some(subdomain_count),
            );
        }

        // Disable the domain first so new subdomains or reverse proxies cannot
        // race in while slow remote DNS deletions are running.
        if domain.enabled {
            domain.set_enabled(&state.database, false).await?;
        }

        // Re-check reverse proxy references after disabling.
        let proxy_count = crate::service::reverse_proxies_on_domain(&state, domain.uuid).await?;
        if proxy_count > 0 {
            return conflict(
                format!(
                    "{proxy_count} reverse prox{} still use this domain, delete them in the Reverse Proxy Manager first",
                    if proxy_count == 1 { "y" } else { "ies" }
                ),
                "reverse_proxies",
                None,
            );
        }
        let proxy_cleanup_count =
            crate::service::reverse_proxy_cleanups_on_domain(&state, domain.uuid).await?;
        if proxy_cleanup_count > 0 {
            return conflict(
                format!(
                    "{proxy_cleanup_count} pending reverse proxy DNS cleanup(s) still reference this domain, try again once they complete"
                ),
                "reverse_proxy_cleanup",
                None,
            );
        }

        let snapshotted = Subdomain::all_by_domain_uuid_write(&state.database, domain.uuid).await?;
        if !snapshotted.is_empty() && !params.force {
            let count = snapshotted.len() as i64;
            return conflict(
                format!("domain still has {count} subdomain(s), pass force to delete them"),
                "subdomains",
                Some(count),
            );
        }

        let deleted_count = snapshotted.len() as i64;
        if !snapshotted.is_empty() {
            match domain.provider_client(&state.database).await {
                Ok(provider) => {
                    for subdomain in &snapshotted {
                        for record in subdomain.records.iter() {
                            if let Err(err) = provider.delete_record(&record.id).await {
                                tracing::warn!(
                                    domain = %domain.domain,
                                    subdomain = %subdomain.name,
                                    record = %record.id,
                                    "failed to delete dns record during domain deletion: {err:?}"
                                );
                            }
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        domain = %domain.domain,
                        "failed to build dns provider for domain deletion: {err:?}"
                    );
                }
            }

            let uuids: Vec<uuid::Uuid> = snapshotted.iter().map(|s| s.uuid).collect();
            Subdomain::delete_by_uuids(&state.database, &uuids).await?;
        }

        if let Err(err) = domain.delete(&state.database).await {
            if is_foreign_key_violation(&err) {
                return conflict(
                    "domain still has active subdomains or references and could not be deleted"
                        .to_string(),
                    "in_use",
                    None,
                );
            }
            return Err(err.into());
        }

        activity_logger
            .log(
                "subdomains:domain.delete",
                serde_json::json!({
                    "uuid": domain.uuid,
                    "domain": domain.domain,
                    "provider": domain.provider,
                    "zone_id": domain.zone_id,
                    "subdomains_deleted": deleted_count,
                }),
            )
            .await;

        ApiResponse::new_serialized(Response {}).ok()
    }
}

pub fn router(state: &State) -> OpenApiRouter<State> {
    OpenApiRouter::new()
        .routes(routes!(patch::route))
        .routes(routes!(delete::route))
        .nest("/verify", verify::router(state))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), auth))
        .with_state(state.clone())
}
