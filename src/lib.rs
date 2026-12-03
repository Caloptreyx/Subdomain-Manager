use indexmap::IndexMap;
use shared::{
    Extendible, State,
    extensions::{
        Extension, ExtensionPermissionsBuilder, ExtensionRouteBuilder,
        background_tasks::BackgroundTaskBuilder, settings::ExtensionSettingsDeserializer,
    },
    models::{
        BaseModel, CreatableModel, DeletableModel, EventEmittingModel, ListenerPriority,
        UpdatableModel,
        server::{ApiServerFeatureLimits, Server, ServerEvent},
        server_allocation::ServerAllocation,
    },
    permissions::PermissionGroup,
};
use std::{sync::Arc, time::Duration};

mod cleanup;
mod db;
mod model;
mod providers;
mod records;
mod routes;
mod service;
mod settings;

#[derive(Default)]
pub struct ExtensionStruct;

#[async_trait::async_trait]
impl Extension for ExtensionStruct {
    async fn initialize(&mut self, _state: State) {
        // SELECT-side: load servers.subdomain_limit with every Server.
        Server::register_model_extension(model::ServerExtension);

        // CREATE: take `feature_limits.subdomains` from the payload, else the
        // extension's configured default limit.
        Server::register_create_handler(
            ListenerPriority::Normal,
            |options, query_builder, state, _transaction| {
                Box::pin(async move {
                    let limit = match options
                        .feature_limits
                        .parse_extended::<model::ExtendedApiServerFeatureLimits>()
                        .ok()
                        .and_then(|extended| extended.subdomains)
                    {
                        Some(limit) => limit,
                        None => state
                            .settings
                            .get()
                            .await
                            .and_then(|settings| {
                                settings
                                    .find_extension_settings::<settings::ExtensionSettingsData>()
                                    .map(|extension| extension.default_limit)
                            })
                            .unwrap_or(0),
                    };

                    // the column is NOT NULL - always write a value
                    query_builder.set("subdomain_limit", limit.max(0));
                    Ok(())
                })
            },
        );

        // UPDATE: only write when the client actually sent `subdomains` -
        // Option<i32> keeps "absent" distinct from "set to 0".
        Server::register_update_handler(
            ListenerPriority::Normal,
            |_server, options, query_builder, _state, _transaction| {
                Box::pin(async move {
                    if let Some(feature_limits) = &options.feature_limits
                        && let Ok(extended) =
                            feature_limits.parse_extended::<model::ExtendedApiServerFeatureLimits>()
                        && let Some(value) = extended.subdomains
                    {
                        query_builder.set("subdomain_limit", Some(value.max(0)));
                    }
                    Ok(())
                })
            },
        );

        // DELETE (Server): enqueue remote DNS records inside the delete
        // transaction so no external HTTP calls or separate DB connections run
        // inside the hook, and rolled-back deletions never wipe DNS.
        Server::register_delete_handler(
            ListenerPriority::Normal,
            |server, _options, _state, transaction| {
                Box::pin(async move {
                    if let Err(err) =
                        db::CleanupJob::enqueue_for_server_tx(transaction, server.uuid).await
                    {
                        tracing::warn!(
                            server = %server.uuid,
                            "failed to enqueue dns cleanup for deleted server: {err:?}"
                        );
                    }

                    Ok(())
                })
            },
        );

        // DELETE (ServerAllocation): enqueue DNS records and detach subdomains
        // inside the delete transaction.
        ServerAllocation::register_delete_handler(
            ListenerPriority::Normal,
            |allocation, _options, _state, transaction| {
                Box::pin(async move {
                    if let Err(err) = db::CleanupJob::enqueue_and_clear_for_allocation_tx(
                        transaction,
                        allocation.uuid,
                    )
                    .await
                    {
                        tracing::warn!(
                            allocation = %allocation.uuid,
                            "failed to enqueue dns cleanup for deleted allocation: {err:?}"
                        );
                    }

                    Ok(())
                })
            },
        );

        Server::register_event_handler(|state, event| async move {
            if let ServerEvent::TransferCompleted {
                server,
                successful: true,
                ..
            } = &*event
                && let Err(err) = db::CleanupJob::enqueue_and_clear_for_server_transfer(
                    &state.database,
                    server.uuid,
                )
                .await
            {
                tracing::warn!(
                    server = %server.uuid,
                    "failed to enqueue dns cleanup after transfer: {err:?}"
                );
            }
            Ok(())
        });

        // Expose the column on `feature_limits.subdomains` in server API JSON.
        ApiServerFeatureLimits::extend_validated(
            |server, _state| {
                Box::pin(
                    async move { Ok(server.parse_model_extension::<model::ServerExtension>()?) },
                )
            },
            |_limits, extension, _state| model::ExtendedApiServerFeatureLimits {
                subdomains: Some(extension.subdomain_limit),
            },
        );
    }

    async fn initialize_background_tasks(
        &mut self,
        _state: State,
        builder: BackgroundTaskBuilder,
    ) -> BackgroundTaskBuilder {
        builder
            .add_task("dev.caloptreyx.subdomains::cleanup", |state| async move {
                match cleanup::drain_once(&state).await {
                    Ok(0) => {
                        tokio::time::sleep(Duration::from_secs(15)).await;
                        Ok(())
                    }
                    Ok(_) => Ok(()),
                    Err(err) => {
                        tokio::time::sleep(Duration::from_secs(15)).await;
                        Err(err)
                    }
                }
            })
            .await;

        builder
    }

    async fn initialize_router(
        &mut self,
        state: State,
        builder: ExtensionRouteBuilder,
    ) -> ExtensionRouteBuilder {
        builder
            .add_admin_api_router(|router| {
                router.nest(
                    "/extensions/dev.caloptreyx.subdomains",
                    routes::admin::router(&state),
                )
            })
            .add_client_server_api_router(|router| {
                router.nest("/subdomains", routes::server::router(&state))
            })
    }

    async fn initialize_permissions(
        &mut self,
        _state: State,
        mut builder: ExtensionPermissionsBuilder,
    ) -> ExtensionPermissionsBuilder {
        builder.server_permissions.insert(
            "subdomains",
            PermissionGroup {
                description: "Permissions that control the ability to manage subdomains for this server.",
                permissions: IndexMap::from([
                    (
                        "read",
                        "Allows viewing the server's subdomains, its limit and the available domains.",
                    ),
                    (
                        "create",
                        "Allows creating new subdomains for the server.",
                    ),
                    (
                        "update",
                        "Allows editing, renaming, and syncing the server's subdomains.",
                    ),
                    (
                        "delete",
                        "Allows deleting the server's subdomains.",
                    ),
                ]),
            },
        );

        builder.admin_permissions.insert(
            "subdomains",
            PermissionGroup {
                description: "Permissions that control the ability to manage the subdomain manager extension.",
                permissions: IndexMap::from([
                    (
                        "read",
                        "Allows viewing the extension's settings, domains and all created subdomains.",
                    ),
                    (
                        "manage",
                        "Allows changing settings and managing DNS domains and subdomains.",
                    ),
                ]),
            },
        );

        builder
    }

    async fn settings_deserializer(&self, _state: State) -> ExtensionSettingsDeserializer {
        Arc::new(settings::ExtensionSettingsDataDeserializer)
    }
}
