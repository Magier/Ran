include!(concat!(env!("OUT_DIR"), "/openapi_generated.rs"));

mod api_handlers;
pub mod mcp;
mod operations;
pub mod participant;
mod permission_assessments;
mod service;
mod sse;
mod state_conversions;
pub mod viewers;

pub use api_handlers::frontend_handler;
pub use mcp::McpConfig;
// The generated `router<S: ApiService>` uses this trait in the crate root.
// Re-exporting it here also preserves `api::ApiService` for downstream crates.
pub use service::{ApiService, AttackFlowProfile};
pub use sse::{serialize_sse_event, SseEventBus, SsePayload};

/// Keep frontend compression separate from API responses and long-lived SSE.
/// Debug builds still proxy Vite unchanged, including its HMR headers.
pub fn frontend_router() -> axum::Router {
    let router = axum::Router::new().fallback(frontend_handler);
    #[cfg(not(debug_assertions))]
    let router = router.layer(tower_http::compression::CompressionLayer::new());
    router
}

pub fn router_with_sse<S: ApiService>(service: S) -> axum::Router {
    axum::Router::new()
        .route(
            "/api/participants",
            axum::routing::get(participant::list::<S>).post(participant::create::<S>),
        )
        .route(
            "/events",
            axum::routing::get(api_handlers::events_sse_handler::<S>),
        )
        .route(
            "/api/entities/display-name",
            axum::routing::put(api_handlers::set_entity_display_name_handler::<S>),
        )
        .route(
            "/api/graph",
            axum::routing::get(api_handlers::graph_handler::<S>),
        )
        .route(
            "/api/ui-config",
            axum::routing::get(api_handlers::ui_config_handler::<S>),
        )
        .route(
            "/api/armory",
            axum::routing::get(api_handlers::armory_handler::<S>),
        )
        .route(
            "/api/armory/vocabulary",
            axum::routing::get(api_handlers::armory_vocabulary_handler),
        )
        .route(
            "/api/armory/{action_id}/resolution",
            axum::routing::get(api_handlers::action_resolution_handler::<S>)
                .post(api_handlers::resolve_action_handler::<S>),
        )
        .route(
            "/api/applicable-ttps",
            axum::routing::get(api_handlers::applicable_ttps_handler::<S>),
        )
        .route(
            "/api/eligible-auth-identities",
            axum::routing::get(api_handlers::eligible_auth_identities_handler::<S>),
        )
        .route(
            "/api/recommendations",
            axum::routing::get(api_handlers::recommendations_handler::<S>),
        )
        .route(
            "/api/scoring/profile",
            axum::routing::get(api_handlers::get_scoring_profile_handler::<S>)
                .put(api_handlers::update_scoring_profile_handler::<S>),
        )
        .route(
            "/api/scoring/profile/save",
            axum::routing::post(api_handlers::save_scoring_profile_handler::<S>),
        )
        .route(
            "/api/scoring/profile/reset",
            axum::routing::post(api_handlers::reset_scoring_profile_handler::<S>),
        )
        .route(
            "/api/scoring/calibrate",
            axum::routing::post(api_handlers::calibrate_scoring_handler::<S>),
        )
        .route(
            "/api/action/execute",
            axum::routing::post(api_handlers::execute_action_handler::<S>),
        )
        .route(
            "/api/campaign-state",
            axum::routing::get(api_handlers::campaign_state_handler::<S>),
        )
        .route(
            "/api/kubetier",
            axum::routing::get(api_handlers::kubetier_handler::<S>),
        )
        .route(
            "/api/campaign/reset",
            axum::routing::post(api_handlers::reset_campaign_handler::<S>),
        )
        .route(
            "/api/attack-flow",
            axum::routing::get(api_handlers::attack_flow_export::<S>),
        )
        .route(
            "/api/flow",
            axum::routing::get(api_handlers::flow_handler::<S>),
        )
        .route(
            "/api/execution-records",
            axum::routing::get(api_handlers::execution_records_handler::<S>),
        )
        .route(
            "/api/execution-records/{id}",
            axum::routing::get(api_handlers::execution_record_by_id_handler::<S>),
        )
        .route(
            "/api/openapi.yaml",
            axum::routing::get(api_handlers::openapi_spec_handler),
        )
        .route(
            "/api/docs",
            axum::routing::get(api_handlers::swagger_ui_handler),
        )
        .route(
            "/api/files",
            axum::routing::get(api_handlers::file_content_handler::<S>),
        )
        .route(
            "/api/plans",
            axum::routing::post(api_handlers::execute_plan_handler::<S>),
        )
        .route(
            "/api/plans/available",
            axum::routing::get(api_handlers::list_plans_handler::<S>),
        )
        .route(
            "/api/plans/load",
            axum::routing::post(api_handlers::load_plan_handler::<S>),
        )
        .route(
            "/api/plans/export",
            axum::routing::get(api_handlers::export_plan_handler::<S>),
        )
        .route(
            "/api/plans/{plan_id}",
            axum::routing::get(api_handlers::plan_status_handler::<S>),
        )
        .with_state(service.clone())
        .merge(router(service.clone()))
        .layer(axum::middleware::from_fn_with_state(
            service,
            participant::participant_middleware::<S>,
        ))
}

pub fn router_with_sse_and_mcp<S: ApiService + 'static>(
    service: S,
    mcp_config: McpConfig,
) -> axum::Router {
    router_with_sse(service.clone()).merge(mcp::mcp_router(service, mcp_config))
}
