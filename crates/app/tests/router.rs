//! Guard the production router composition: frontend assets are compressed,
//! API and SSE responses are not.
//! Run after `pnpm --prefix frontend build`: cargo test -p app --release --test router

use std::sync::{Arc, RwLock};

/// A real `AppState` with no Kubernetes client. Nothing here contacts a cluster.
fn state() -> (app::AppState, campaign::CampaignEventBus) {
    let cluster = ran_domain::K8sCluster::new("test".to_string());
    let campaign = Arc::new(RwLock::new(campaign::Campaign::bootstrap(
        "Test",
        cluster.clone(),
    )));
    let (c2_handle, _c2_events, _c2_manager) =
        c2::C2Manager::new(32, None, std::collections::HashMap::new());
    let campaign_events = campaign::CampaignEventBus::new(32);
    let state = app::AppState::new(
        None,
        campaign,
        c2_handle,
        armory::Armory::from_ttps(Vec::new()),
        app::config::NamespaceFilter::default(),
        utility_ai::Profile::default(),
        utility_ai::Profile::default(),
        None,
        false,
        false,
        "Test".to_string(),
        campaign::InitialKnowledge {
            clusters: vec![campaign::InitialClusterKnowledge {
                cluster,
                provenance: std::collections::BTreeSet::from([
                    campaign::KnowledgeProvenance::Operator,
                ]),
            }],
            ..Default::default()
        },
        campaign_events.clone(),
        std::path::PathBuf::from("plans"),
        kubetier::Catalog::embedded(),
    );
    (state, campaign_events)
}

#[tokio::test]
async fn display_name_updates_are_validated_and_broadcast() {
    use serde_json::json;

    let _ = rustls::crypto::ring::default_provider().install_default();
    let (state, events) = state();
    let mut subscriber = events.subscribe();
    let router = api::router_with_sse(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let endpoint = format!("{origin}/api/entities/display-name");
    let id = "c2/test";
    for (body, expected) in [
        (json!({"displayName": "test"}), 400),
        (json!({"entityId": " ", "displayName": "test"}), 400),
        (json!({"entityId": id, "displayName": "  "}), 400),
        (json!({"entityId": id, "displayName": "label\n"}), 400),
        (
            json!({"entityId": id, "displayName": "猫".repeat(129)}),
            400,
        ),
        (
            json!({"entityId": "not-an-entity", "displayName": "ok"}),
            404,
        ),
    ] {
        let response = client.put(&endpoint).json(&body).send().await.unwrap();
        assert_eq!(response.status(), expected);
    }
    assert!(matches!(
        subscriber.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));

    let label = "猫".repeat(128);
    let response = client
        .put(&endpoint)
        .json(&json!({"entityId": id, "displayName": format!(" {label} ")}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 204);
    assert!(response.bytes().await.unwrap().is_empty());
    assert!(matches!(
        subscriber.try_recv(),
        Ok(campaign::CampaignEvent::EntityDisplayNameChanged { entity_id, display_name })
            if entity_id == id && display_name == label
    ));
    let state: serde_json::Value = client
        .get(format!("{origin}/api/campaign-state"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(state["entities"][id]["displayName"], label);
    server.abort();
}

#[cfg(not(debug_assertions))]
#[tokio::test]
async fn only_frontend_assets_are_compressed() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (state, campaign_events) = state();
    let router = app::router(
        state,
        api::McpConfig {
            campaign_events,
            parsers_dir: None,
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    // Keep Content-Encoding visible even when workspace feature unification
    // turns on reqwest's gzip/brotli decoding.
    let client = reqwest::Client::builder()
        .no_gzip()
        .no_brotli()
        .build()
        .unwrap();
    let get = |path: &str| {
        client
            .get(format!("{origin}{path}"))
            .header("Accept-Encoding", "br, gzip")
            .send()
    };

    let frontend = get("/").await.unwrap();
    assert_eq!(frontend.status(), 200);
    assert_eq!(frontend.headers()["content-encoding"], "br");

    let api = get("/api/ui-config").await.unwrap();
    assert_eq!(api.status(), 200);
    assert_eq!(api.headers()["content-type"], "application/json");
    assert!(api.headers().get("content-encoding").is_none());
    assert!(api.headers().get("cache-control").is_none());

    let sse = get("/events").await.unwrap();
    assert_eq!(sse.status(), 200);
    assert!(sse.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/event-stream"));
    assert!(sse.headers().get("content-encoding").is_none());

    server.abort();
}
