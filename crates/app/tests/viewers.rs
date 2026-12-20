use std::sync::{Arc, RwLock};

use serde_json::{json, Value};

fn state() -> (
    app::AppState,
    campaign::CampaignEventBus,
    Vec<tokio::task::JoinHandle<()>>,
) {
    let initial = campaign::InitialKnowledge::default();
    let campaign = Arc::new(RwLock::new(campaign::Campaign::bootstrap_with_knowledge(
        "Test",
        initial.clone(),
    )));
    let (c2, events_rx, manager) = c2::C2Manager::new(32, None, std::collections::HashMap::new());
    let manager = tokio::spawn(manager.run());
    let events = campaign::CampaignEventBus::new(32);
    let processor = campaign::spawn_c2_event_processor(campaign.clone(), events_rx, events.clone());
    let state = app::AppState::new(
        None,
        campaign,
        c2,
        armory::Armory::from_ttps(Vec::new()),
        Default::default(),
        Default::default(),
        Default::default(),
        None,
        false,
        false,
        "Test".into(),
        initial,
        events.clone(),
        "plans".into(),
        kubetier::Catalog::embedded(),
    );
    (state, events, vec![manager, processor])
}

struct Client {
    response: reqwest::Response,
    buffer: String,
}
impl Client {
    async fn connect(http: &reqwest::Client, base: &str, query: &str) -> Self {
        let response = http
            .get(format!("{base}/events?{query}"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        Self {
            response,
            buffer: String::new(),
        }
    }
    async fn next(&mut self, kind: &str) -> Value {
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                while let Some(end) = self.buffer.find("\n\n") {
                    let frame: String = self.buffer.drain(..end + 2).collect();
                    if let Some(data) = frame.lines().find_map(|line| line.strip_prefix("data: ")) {
                        let event: Value = serde_json::from_str(data).unwrap();
                        if event["type"] == kind {
                            return event["data"].clone();
                        }
                    }
                }
                let chunk = self
                    .response
                    .chunk()
                    .await
                    .unwrap()
                    .expect("open SSE stream");
                self.buffer.push_str(std::str::from_utf8(&chunk).unwrap());
            }
        })
        .await
        .expect("SSE event arrived")
    }
}

struct Server(tokio::task::JoinHandle<()>);

impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn serve(state: app::AppState) -> (String, Server) {
    let router = api::router_with_sse(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (base, Server(server))
}

#[tokio::test]
async fn campaign_events_reach_only_subscribers_of_the_publishing_app() {
    use api::ApiService;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (app_a, _, tasks_a) = state();
    let (app_b, _, tasks_b) = state();
    let _tasks: Vec<_> = tasks_a.into_iter().chain(tasks_b).map(Server).collect();
    let (base_a, _server_a) = serve(app_a.clone()).await;
    let (base_b, _server_b) = serve(app_b.clone()).await;
    let http = reqwest::Client::new();
    let mut first = Client::connect(&http, &base_a, "viewer=one").await;
    let mut second = Client::connect(&http, &base_a, "viewer=two").await;
    let mut other = Client::connect(&http, &base_b, "viewer=three").await;

    // Publishing in order gives B a positive delivery check. A shared channel
    // would deliver A's marker to B first.
    for (app, id) in [(&app_a, "from-a"), (&app_b, "from-b")] {
        app.sse_events()
            .publish(api::PlanCompleteSseData { plan_id: id.into() });
    }
    for (client, id) in [
        (&mut first, "from-a"),
        (&mut second, "from-a"),
        (&mut other, "from-b"),
    ] {
        assert_eq!(client.next("plan-complete").await["planId"], id);
    }
}

#[tokio::test]
async fn viewers_snapshot_join_leave_reconnect_and_reset() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (state, _, manager) = state();
    let state = state.with_viewer_presence(api::viewers::ViewerPresence::new(
        std::time::Duration::from_millis(100),
    ));
    let profile = api::ApiService::participant_store(&state)
        .create("Alice", ran_domain::ParticipantKind::Human)
        .unwrap();
    let (base, _server) = serve(state).await;
    let _managers: Vec<_> = manager.into_iter().map(Server).collect();
    let http = reqwest::Client::new();
    for query in [
        "participant=unknown".to_owned(),
        "viewer=".to_owned(),
        format!("viewer={}", "x".repeat(129)),
    ] {
        assert_eq!(
            http.get(format!("{base}/events?{query}"))
                .send()
                .await
                .unwrap()
                .status(),
            400
        );
    }
    let mut alice = Client::connect(
        &http,
        &base,
        &format!("participant={}&viewer=ignored", profile.id),
    )
    .await;
    let alice_view = json!({"viewerId":format!("p:{}", profile.id),"label":"Alice"});
    assert_eq!(alice.next("viewers").await, json!({"viewers":[alice_view]}));
    assert_eq!(alice.next("viewer-joined").await, alice_view);
    let mut anon = Client::connect(&http, &base, "viewer=stable").await;
    let anonymous = json!({"viewerId":"a:stable","label":"Anonymous 1"});
    let snapshot = anon.next("viewers").await;
    assert_eq!(snapshot["viewers"].as_array().unwrap().len(), 2);
    assert!(snapshot["viewers"].as_array().unwrap().contains(&anonymous));
    assert_eq!(alice.next("viewer-joined").await, anonymous);
    let mut duplicate = Client::connect(&http, &base, "viewer=stable").await;
    assert_eq!(
        duplicate.next("viewers").await["viewers"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // Dropping one tab leaves the shared viewer present.
    drop(anon);
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let mut observer = Client::connect(&http, &base, "viewer=observer").await;
    assert_eq!(
        observer.next("viewers").await["viewers"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    // Reconnection during grace prevents a leave and a second join.
    drop(duplicate);
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    let mut reconnected = Client::connect(&http, &base, "viewer=stable").await;
    reconnected.next("viewers").await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    // Queued observer join is the only join since the original anonymous join.
    assert_eq!(alice.next("viewer-joined").await["viewerId"], "a:observer");
    assert!(tokio::time::timeout(
        std::time::Duration::from_millis(30),
        alice.next("viewer-left")
    )
    .await
    .is_err());
    let reset = http
        .post(format!("{base}/api/campaign/reset"))
        .send()
        .await
        .unwrap();
    let status = reset.status();
    let body = reset.text().await.unwrap();
    assert!(status.is_success(), "{status}: {body}");
    drop(reconnected);
    assert_eq!(alice.next("viewer-left").await, anonymous);
    let mut returned = Client::connect(&http, &base, "viewer=stable").await;
    let snapshot = returned.next("viewers").await;
    assert!(snapshot["viewers"].as_array().unwrap().contains(&anonymous));
    assert_eq!(alice.next("viewer-joined").await, anonymous);
}
