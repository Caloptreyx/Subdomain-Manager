use super::State;
use axum::{
    extract::{Path, Request},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};
use shared::{
    GetState,
    models::{server::GetServer, user::GetPermissionManager},
    response::ApiResponse,
};
use utoipa_axum::{router::OpenApiRouter, routes};

pub type GetSubdomain = shared::extract::ConsumingExtension<crate::db::Subdomain>;

pub async fn auth(
    state: GetState,
    permissions: GetPermissionManager,
    server: GetServer,
    Path(subdomain): Path<Vec<String>>,
    mut req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    if let Err(err) = permissions
        .has_server_permission("subdomains.read")
        .or_else(|_| permissions.has_server_permission("subdomains.update"))
        .or_else(|_| permissions.has_server_permission("subdomains.delete"))
    {
        return Ok(err.into_response());
    }

    let subdomain = match subdomain.get(1).map(|s| s.parse::<uuid::Uuid>()) {
        Some(Ok(uuid)) => uuid,
        _ => {
            return Ok(ApiResponse::error("invalid subdomain uuid")
                .with_status(StatusCode::BAD_REQUEST)
                .into_response());
        }
    };

    let subdomain = match crate::db::Subdomain::by_uuid(&state.database, subdomain).await {
        Ok(Some(subdomain)) if subdomain.server_uuid == server.uuid => subdomain,
        Ok(_) => {
            return Ok(ApiResponse::error("subdomain not found")
                .with_status(StatusCode::NOT_FOUND)
                .into_response());
        }
        Err(err) => return Ok(ApiResponse::from(err).into_response()),
    };

    req.extensions_mut().insert(server.0);
    req.extensions_mut().insert(subdomain);

    Ok(next.run(req).await)
}

mod patch {
    use crate::{
        db::{ApiSubdomain, Subdomain},
        service::{self, UpdateInput, UpdateOptions},
    };
    use axum::http::StatusCode;
    use garde::Validate;
    use serde::{Deserialize, Serialize};
    use shared::{
        ApiError, GetState,
        models::{
            server::{GetServer, GetServerActivityLogger},
            user::GetPermissionManager,
        },
        response::{ApiResponse, ApiResponseResult},
    };
    use utoipa::ToSchema;

    use super::GetSubdomain;

    #[derive(ToSchema, Validate, Deserialize)]
    pub struct Payload {
        #[garde(skip)]
        #[serde(default)]
        allocation_uuid: Option<uuid::Uuid>,
        #[garde(length(chars, min = 1, max = 63))]
        #[schema(min_length = 1, max_length = 63)]
        #[serde(default)]
        name: Option<String>,
        #[garde(skip)]
        #[serde(default)]
        domain_uuid: Option<uuid::Uuid>,
    }

    #[derive(ToSchema, Serialize)]
    struct Response {
        subdomain: ApiSubdomain,
    }

    #[utoipa::path(patch, path = "/", responses(
        (status = OK, body = inline(Response)),
        (status = BAD_REQUEST, body = ApiError),
        (status = UNAUTHORIZED, body = ApiError),
        (status = NOT_FOUND, body = ApiError),
        (status = CONFLICT, body = ApiError),
    ), params(
        (
            "server" = uuid::Uuid,
            description = "The server ID",
            example = "123e4567-e89b-12d3-a456-426614174000",
        ),
        (
            "subdomain" = uuid::Uuid,
            description = "The subdomain ID",
            example = "123e4567-e89b-12d3-a456-426614174000",
        ),
    ), request_body = inline(Payload))]
    pub async fn route(
        state: GetState,
        permissions: GetPermissionManager,
        server: GetServer,
        mut subdomain: GetSubdomain,
        activity_logger: GetServerActivityLogger,
        shared::Payload(data): shared::Payload<Payload>,
    ) -> ApiResponseResult {
        permissions.has_server_permission("subdomains.update")?;

        if let Err(errors) = shared::utils::validate_data(&data) {
            return ApiResponse::new_serialized(ApiError::new_strings_value(errors))
                .with_status(StatusCode::BAD_REQUEST)
                .ok();
        }

        let previous_name = subdomain.name.clone();
        let previous_domain_uuid = subdomain.domain_uuid;
        let previous_allocation_uuid = subdomain.allocation_uuid;

        service::update(
            &state,
            &server,
            &mut subdomain,
            UpdateInput {
                name: data.name,
                domain_uuid: data.domain_uuid,
                allocation_uuid: data.allocation_uuid,
            },
            UpdateOptions {
                enforce_blacklist: true,
                enforce_scoping: true,
            },
        )
        .await?;

        let api_subdomain = Subdomain::by_uuid_joined_write(&state.database, subdomain.uuid)
            .await?
            .ok_or_else(|| anyhow::anyhow!("subdomain not found after update"))?
            .into_subdomain_api();

        activity_logger
            .log(
                "server:subdomains.update",
                serde_json::json!({
                    "uuid": subdomain.uuid,
                    "previous_name": previous_name,
                    "previous_domain_uuid": previous_domain_uuid,
                    "previous_allocation_uuid": previous_allocation_uuid,
                    "name": subdomain.name,
                    "domain_uuid": subdomain.domain_uuid,
                    "fqdn": api_subdomain.fqdn,
                    "allocation_uuid": subdomain.allocation_uuid,
                }),
            )
            .await;

        ApiResponse::new_serialized(Response {
            subdomain: api_subdomain,
        })
        .ok()
    }
}

mod sync {
    use crate::service::{self, SyncResult};
    use shared::{
        ApiError, GetState,
        models::{
            server::{GetServer, GetServerActivityLogger},
            user::{GetPermissionManager, GetUser},
        },
        response::{ApiResponse, ApiResponseResult},
    };

    use super::GetSubdomain;

    #[utoipa::path(post, path = "/sync", responses(
        (status = OK, body = SyncResult),
        (status = BAD_REQUEST, body = ApiError),
        (status = UNAUTHORIZED, body = ApiError),
        (status = NOT_FOUND, body = ApiError),
        (status = TOO_MANY_REQUESTS, body = ApiError),
        (status = BAD_GATEWAY, body = ApiError),
    ), params(
        (
            "server" = uuid::Uuid,
            description = "The server ID",
            example = "123e4567-e89b-12d3-a456-426614174000",
        ),
        (
            "subdomain" = uuid::Uuid,
            description = "The subdomain ID",
            example = "123e4567-e89b-12d3-a456-426614174000",
        ),
    ))]
    pub async fn route(
        state: GetState,
        permissions: GetPermissionManager,
        user: GetUser,
        server: GetServer,
        mut subdomain: GetSubdomain,
        activity_logger: GetServerActivityLogger,
    ) -> ApiResponseResult {
        permissions.has_server_permission("subdomains.update")?;

        state
            .cache
            .ratelimit(
                format!("client/servers/{}/subdomains/sync", server.uuid),
                10,
                60,
                user.uuid.to_string(),
            )
            .await?;

        let result = service::sync(&state, &server, &mut subdomain).await?;

        activity_logger
            .log(
                "server:subdomains.sync",
                serde_json::json!({
                    "uuid": subdomain.uuid,
                    "name": subdomain.name,
                    "domain_uuid": subdomain.domain_uuid,
                    "status": result.status,
                    "created": result.created,
                    "deleted": result.deleted,
                }),
            )
            .await;

        ApiResponse::new_serialized(result).ok()
    }
}

mod delete {
    use crate::service;
    use serde::Serialize;
    use shared::{
        ApiError, GetState,
        models::{
            server::{GetServer, GetServerActivityLogger},
            user::GetPermissionManager,
        },
        response::{ApiResponse, ApiResponseResult},
    };
    use utoipa::ToSchema;

    use super::GetSubdomain;

    #[derive(ToSchema, Serialize)]
    struct Response {}

    #[utoipa::path(delete, path = "/", responses(
        (status = OK, body = inline(Response)),
        (status = UNAUTHORIZED, body = ApiError),
        (status = NOT_FOUND, body = ApiError),
        (status = BAD_GATEWAY, body = ApiError),
    ), params(
        (
            "server" = uuid::Uuid,
            description = "The server ID",
            example = "123e4567-e89b-12d3-a456-426614174000",
        ),
        (
            "subdomain" = uuid::Uuid,
            description = "The subdomain ID",
            example = "123e4567-e89b-12d3-a456-426614174000",
        ),
    ))]
    pub async fn route(
        state: GetState,
        permissions: GetPermissionManager,
        _server: GetServer,
        mut subdomain: GetSubdomain,
        activity_logger: GetServerActivityLogger,
    ) -> ApiResponseResult {
        permissions.has_server_permission("subdomains.delete")?;

        service::delete(&state, &mut subdomain, false).await?;

        activity_logger
            .log(
                "server:subdomains.delete",
                serde_json::json!({
                    "uuid": subdomain.uuid,
                    "name": subdomain.name,
                    "domain_uuid": subdomain.domain_uuid,
                    "created": subdomain.created,
                }),
            )
            .await;

        ApiResponse::new_serialized(Response {}).ok()
    }
}

pub fn router(state: &State) -> OpenApiRouter<State> {
    OpenApiRouter::new()
        .routes(routes!(patch::route))
        .routes(routes!(sync::route))
        .routes(routes!(delete::route))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), auth))
        .with_state(state.clone())
}
