use super::State;
use utoipa_axum::{router::OpenApiRouter, routes};

mod get {
    use crate::db::{ApiCleanupJob, CleanupJob};
    use serde::Serialize;
    use shared::{
        ApiError, GetState,
        models::user::GetPermissionManager,
        response::{ApiResponse, ApiResponseResult},
    };
    use utoipa::ToSchema;

    #[derive(ToSchema, Serialize)]
    struct Response {
        jobs: Vec<ApiCleanupJob>,
    }

    #[utoipa::path(get, path = "/", responses(
        (status = OK, body = inline(Response)),
        (status = UNAUTHORIZED, body = ApiError),
    ))]
    pub async fn route(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
        permissions.has_admin_permission("subdomains.read")?;

        let jobs = CleanupJob::all_joined(&state.database).await?;

        ApiResponse::new_serialized(Response {
            jobs: jobs.into_iter().map(|job| job.into_api()).collect(),
        })
        .ok()
    }
}

mod retry {
    use crate::{cleanup, db::CleanupJob};
    use axum::{extract::Path, http::StatusCode};
    use serde::Serialize;
    use shared::{
        ApiError, GetState,
        models::{admin_activity::GetAdminActivityLogger, user::GetPermissionManager},
        response::{ApiResponse, ApiResponseResult},
    };
    use utoipa::ToSchema;

    #[derive(ToSchema, Serialize)]
    struct Response {
        status: &'static str,
        remaining: usize,
        error: Option<String>,
    }

    #[utoipa::path(post, path = "/{id}/retry", responses(
        (status = OK, body = inline(Response)),
        (status = UNAUTHORIZED, body = ApiError),
        (status = NOT_FOUND, body = ApiError),
    ), params(("id" = i64, description = "The cleanup job ID")))]
    pub async fn route(
        state: GetState,
        permissions: GetPermissionManager,
        activity_logger: GetAdminActivityLogger,
        Path(id): Path<i64>,
    ) -> ApiResponseResult {
        permissions.has_admin_permission("subdomains.manage")?;

        let Some(job) = CleanupJob::by_id(&state.database, id).await? else {
            return ApiResponse::error("cleanup job not found")
                .with_status(StatusCode::NOT_FOUND)
                .ok();
        };

        let domain_uuid = job.domain_uuid;
        let outcome = cleanup::retry_job(&state, job).await?;
        let status = if outcome.completed {
            "completed"
        } else {
            "failed"
        };

        activity_logger
            .log(
                "subdomains:cleanup.retry",
                serde_json::json!({
                    "id": id,
                    "domain_uuid": domain_uuid,
                    "status": status,
                    "remaining": outcome.remaining,
                    "error": outcome.error,
                }),
            )
            .await;

        ApiResponse::new_serialized(Response {
            status,
            remaining: outcome.remaining,
            error: outcome.error,
        })
        .ok()
    }
}

mod delete {
    use crate::db::CleanupJob;
    use axum::{extract::Path, http::StatusCode};
    use serde::Serialize;
    use shared::{
        ApiError, GetState,
        models::{admin_activity::GetAdminActivityLogger, user::GetPermissionManager},
        response::{ApiResponse, ApiResponseResult},
    };
    use utoipa::ToSchema;

    #[derive(ToSchema, Serialize)]
    struct Response {}

    #[utoipa::path(delete, path = "/{id}", responses(
        (status = OK, body = inline(Response)),
        (status = UNAUTHORIZED, body = ApiError),
        (status = NOT_FOUND, body = ApiError),
    ), params(("id" = i64, description = "The cleanup job ID")))]
    pub async fn route(
        state: GetState,
        permissions: GetPermissionManager,
        activity_logger: GetAdminActivityLogger,
        Path(id): Path<i64>,
    ) -> ApiResponseResult {
        permissions.has_admin_permission("subdomains.manage")?;

        if !CleanupJob::delete_returning(&state.database, id).await? {
            return ApiResponse::error("cleanup job not found")
                .with_status(StatusCode::NOT_FOUND)
                .ok();
        }

        activity_logger
            .log(
                "subdomains:cleanup.dismiss",
                serde_json::json!({
                    "id": id,
                }),
            )
            .await;

        ApiResponse::new_serialized(Response {}).ok()
    }
}

pub fn router(state: &State) -> OpenApiRouter<State> {
    OpenApiRouter::new()
        .routes(routes!(get::route))
        .routes(routes!(retry::route))
        .routes(routes!(delete::route))
        .with_state(state.clone())
}
