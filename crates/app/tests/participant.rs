use std::sync::{Arc, RwLock};

use serde_json::{json, Value};

fn state() -> (app::AppState, campaign::CampaignEventBus) {
    let initial = campaign::InitialKnowledge::default();
    let campaign = Arc::new(RwLock::new(campaign::Campaign::bootstrap_with_knowledge(
        "Test",
        initial.clone(),
    )));
    let (c2, _, _) = c2::C2Manager::new(32, None, std::collections::HashMap::new());
    let events = campaign::CampaignEventBus::new(32);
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
    (state, events)
}

fn request(
    client: &reqwest::Client,
    url: &str,
    body: Value,
    participant: Option<&str>,
    session: Option<&str>,
) -> reqwest::RequestBuilder {
    let mut request = client
        .post(url)
        .header("accept", "application/json, text/event-stream")
        .json(&body);
    if let Some(id) = participant {
        request = request.header("x-ran-participant-id", id);
    }
    if let Some(session) = session {
        request = request.header("mcp-session-id", session);
    }
    request
}

async fn initialize(client: &reqwest::Client, url: &str, participant: Option<&str>) -> String {
    let response = request(
        client,
        url,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-03-26", "capabilities": {},
                "clientInfo": {"name": "participant-test", "version": "1"}
            }
        }),
        participant,
        None,
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), 200);
    let session = response.headers()["mcp-session-id"]
        .to_str()
        .unwrap()
        .to_owned();
    // Consume the response so this client can reuse its connection.
    let _ = response.text().await.unwrap();
    let response = request(
        client,
        url,
        json!({
            "jsonrpc": "2.0", "method": "notifications/initialized"
        }),
        participant,
        Some(&session),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), 202);
    session
}

async fn rpc(
    client: &reqwest::Client,
    url: &str,
    session: &str,
    labels: Option<&str>,
    id: u64,
    method: &str,
    params: Value,
) -> Value {
    let response = request(
        client,
        url,
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
        labels,
        Some(session),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), 200);
    let text = response.text().await.unwrap();
    let message: Value = if text.trim_start().starts_with('{') {
        serde_json::from_str(&text).unwrap()
    } else {
        text.lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .filter_map(|data| serde_json::from_str::<Value>(data).ok())
            .find(|message| message.get("id") == Some(&json!(id)))
            .unwrap_or_else(|| panic!("missing JSON-RPC result in {text}"))
    };
    assert!(message.get("error").is_none(), "{message}");
    message["result"].clone()
}

#[tokio::test]
async fn mcp_sessions_accept_valid_or_missing_participant_headers_and_reject_invalid_headers() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (state, campaign_events) = state();
    let registry = api::ApiService::participant_store(&state);
    let human_profile = registry
        .create("Alice", ran_domain::ParticipantKind::Human)
        .unwrap();
    let agent_profile = registry
        .create("Agent", ran_domain::ParticipantKind::Agent)
        .unwrap();
    let alice = human_profile.id.as_str();
    let agent_id = agent_profile.id.as_str();
    let router = api::mcp::mcp_router(
        state,
        api::McpConfig {
            campaign_events,
            parsers_dir: None,
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let human = reqwest::Client::new();
    let agent = reqwest::Client::new();
    let unidentified = reqwest::Client::new();
    let (human_session, agent_session, unidentified_session) = tokio::join!(
        initialize(&human, &url, Some(alice)),
        initialize(&agent, &url, Some(agent_id)),
        initialize(&unidentified, &url, None),
    );
    assert_ne!(human_session, agent_session);
    assert_ne!(human_session, unidentified_session);
    assert_ne!(agent_session, unidentified_session);

    for (client, session, labels) in [
        (&human, &human_session, Some(alice)),
        (&agent, &agent_session, Some(agent_id)),
        (&unidentified, &unidentified_session, None),
    ] {
        let tools = rpc(client, &url, session, labels, 2, "tools/list", json!({})).await;
        let tools = tools["tools"].as_array().unwrap();
        assert!(tools
            .iter()
            .any(|tool| tool["name"] == "get_campaign_state"));
        assert!(!tools.iter().any(|tool| tool["name"] == "get_participant"));
        for (id, labels) in [(3, labels), (4, None)] {
            let result = rpc(
                client,
                &url,
                session,
                labels,
                id,
                "tools/call",
                json!({"name": "get_campaign_state", "arguments": {}}),
            )
            .await;
            assert_ne!(result["isError"], true, "{result}");
            assert!(result["content"]
                .as_array()
                .is_some_and(|content| !content.is_empty()));
        }
    }

    for invalid in [
        request(
            &human,
            &url,
            json!({}),
            Some("unknown"),
            Some(&human_session),
        ),
        request(
            &human,
            &url,
            json!({}),
            Some("has space"),
            Some(&human_session),
        ),
        request(&human, &url, json!({}), Some(alice), Some(&human_session))
            .header("x-ran-participant-id", alice),
        request(
            &agent,
            &url,
            json!({}),
            Some(agent_id),
            Some(&agent_session),
        )
        .header("x-ran-participant-kind", "agent"),
    ] {
        let response = invalid.send().await.unwrap();
        assert_eq!(response.status(), 400);
        let error: Value = response.json().await.unwrap();
        assert!(error["error"].is_string());
    }
    // Rejected labels do not prevent a later unlabelled request on the same session.
    let result = rpc(
        &human,
        &url,
        &human_session,
        None,
        5,
        "tools/call",
        json!({"name": "get_campaign_state", "arguments": {}}),
    )
    .await;
    assert_ne!(result["isError"], true, "{result}");
    server.abort();
}

// Keep all background tasks bounded to the test, including assertion failures.
struct RunningTasks(Vec<tokio::task::JoinHandle<()>>);

impl Drop for RunningTasks {
    fn drop(&mut self) {
        for task in &self.0 {
            task.abort();
        }
    }
}

fn tool_value(result: Value) -> Value {
    assert_ne!(result["isError"], true, "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn rest_and_mcp_executions_keep_independent_request_attribution() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("echo.yaml"),
        r#"
id: participant-echo
name: Participant echo
tactic: Execution
procedures:
  - id: local
    command: 'echo participant-test'
    isLocal: true
"#,
    )
    .unwrap();
    let armory = armory::Armory::load_from_dir(dir.path()).unwrap();
    let initial = campaign::InitialKnowledge::default();
    let campaign = Arc::new(RwLock::new(campaign::Campaign::bootstrap_with_knowledge(
        "Test",
        initial.clone(),
    )));
    let pod = ran_domain::Pod::new("participant-target", "default");
    let target_id = ran_domain::Entity::entity_id(&pod).0;
    campaign
        .write()
        .unwrap()
        .upsert_entity(pod, campaign::KnowledgeProvenance::Action);
    let (c2, c2_events, manager) = c2::C2Manager::new(32, None, std::collections::HashMap::new());
    let events = campaign::CampaignEventBus::new(32);
    let mut campaign_events = events.subscribe();
    let processor = campaign::spawn_c2_event_processor(campaign.clone(), c2_events, events.clone());
    let mut tasks = RunningTasks(vec![processor, tokio::spawn(manager.run())]);
    let state = app::AppState::new(
        None,
        campaign,
        c2,
        armory,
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
    let router = api::router_with_sse_and_mcp(
        state,
        api::McpConfig {
            campaign_events: events,
            parsers_dir: None,
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tasks.0.push(tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap()
    }));
    let human = reqwest::Client::new();
    let agent = reqwest::Client::new();
    let register = |name: &'static str, kind: &'static str| {
        let client = human.clone();
        let base = base.clone();
        async move {
            let response = client
                .post(format!("{base}/api/participants"))
                .json(&json!({"name": name, "kind": kind}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 201);
            response.json::<Value>().await.unwrap()
        }
    };
    let (alice, agent_profile, planner) = tokio::join!(
        register(" Alice ", "human"),
        register("Agent", "agent"),
        register("Planner", "agent")
    );
    assert_eq!(alice["name"], "Alice");
    let alice_id = alice["id"].as_str().unwrap();
    let agent_id = agent_profile["id"].as_str().unwrap();
    let planner_id = planner["id"].as_str().unwrap();
    assert_eq!(
        human
            .get(format!("{base}/api/participant"))
            .send()
            .await
            .unwrap()
            .status(),
        404,
    );
    let mcp_url = format!("{base}/mcp");
    let session = initialize(&agent, &mcp_url, Some(agent_id)).await;
    let action = json!({"action_id": "participant-echo", "target_id": target_id});
    let rest_request = request(
        &human,
        &format!("{base}/api/action/execute"),
        json!({"actionId": "participant-echo", "targetId": target_id,
            "participant": {"id": "spoofed", "kind": "agent"}}),
        Some(alice_id),
        None,
    );
    let (rest, mcp) = tokio::join!(
        rest_request.send(),
        rpc(
            &agent,
            &mcp_url,
            &session,
            Some(agent_id),
            2,
            "tools/call",
            json!({"name": "execute_action", "arguments": action}),
        ),
    );
    let rest = rest.unwrap();
    assert_eq!(rest.status(), 202);
    let rest: Value = rest.json().await.unwrap();
    let mcp = tool_value(mcp);
    let human_id = rest["cmdId"].as_str().unwrap();
    let agent_cmd_id = mcp["cmd_id"].as_str().unwrap();
    assert_ne!(human_id, agent_cmd_id);

    // The same MCP session must not retain labels omitted on a later request.
    let anonymous = tool_value(
        rpc(
            &agent,
            &mcp_url,
            &session,
            None,
            3,
            "tools/call",
            json!({"name": "execute_action", "arguments": {
                "action_id": "participant-echo", "target_id": target_id,
                "participant": {"id": "spoofed", "kind": "human"}
            }}),
        )
        .await,
    );
    let anonymous_id = anonymous["cmd_id"].as_str().unwrap();
    assert_ne!(anonymous_id, human_id);
    assert_ne!(anonymous_id, agent_cmd_id);
    let expected = [
        (human_id, alice.clone()),
        (agent_cmd_id, agent_profile.clone()),
        (anonymous_id, Value::Null),
    ];
    for (index, (id, participant)) in expected.iter().enumerate() {
        let completed = tool_value(rpc(
            &agent, &mcp_url, &session, Some(agent_id),
            10 + index as u64, "tools/call",
            json!({"name": "wait_for_result", "arguments": {"cmd_id": id, "timeout_seconds": 5}}),
        ).await);
        assert_eq!(completed["success"], true, "{completed}");
        assert_eq!(
            completed["stdout"].as_str().unwrap().trim(),
            "participant-test"
        );
        assert_eq!(&completed["participant"], participant, "{completed}");
        let record: Value = human
            .get(format!("{base}/api/execution-records/{id}"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(&record["participant"], participant, "{record}");
        assert_eq!(record["success"], true);
    }

    // A preparation failure still has a command ID and an attributed audit record.
    let failure = request(
        &human,
        &format!("{base}/api/action/execute"),
        json!({"actionId": "missing-action", "targetId": target_id}),
        Some(alice_id),
        None,
    )
    .send()
    .await
    .unwrap();
    assert!(failure.status().is_client_error());
    let failure: Value = failure.json().await.unwrap();
    let failed_id = failure["cmdId"].as_str().unwrap();
    let failed: Value = human
        .get(format!("{base}/api/execution-records/{failed_id}"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(failed["participant"], expected[0].1);
    assert_eq!(failed["success"], false);
    assert!(!failed["fail_reason"].as_str().unwrap().is_empty());

    assert_eq!(failed["parseAudits"], json!([]));
    let history: Vec<Value> = human
        .get(format!("{base}/api/execution-records"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        history.iter().find(|entry| entry["id"] == failed_id),
        Some(&failed)
    );

    let missing = human
        .get(format!("{base}/api/execution-records/unknown-record"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
    assert_eq!(
        missing.json::<Value>().await.unwrap()["error"],
        "execution record 'unknown-record' not found"
    );

    while campaign_events.try_recv().is_ok() {}
    let plan = human.post(format!("{base}/api/plans"))
        .header("x-ran-participant-id", planner_id)
        .body(format!(
            "id: participant-plan\nname: Participant plan\nversion: '1'\nsteps:\n  - id: echo\n    action: participant-echo\n    target:\n      id: {}\n",
            target_id,
        ))
        .send().await.unwrap();
    assert_eq!(plan.status(), 200);
    let plan_cmd = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let campaign::CampaignEvent::TtpExecuted {
                cmd_id, success, ..
            } = campaign_events.recv().await.unwrap()
            {
                assert!(success);
                break cmd_id;
            }
        }
    })
    .await
    .expect("plan echo completed");
    let plan_record: Value = human
        .get(format!("{base}/api/execution-records/{plan_cmd}"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(plan_record["participant"], planner);

    let rest_flow: Value = human
        .get(format!("{base}/api/flow"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let flow = tool_value(
        rpc(
            &agent,
            &mcp_url,
            &session,
            None,
            21,
            "tools/call",
            json!({"name": "get_attack_flow", "arguments": {}}),
        )
        .await,
    );
    for state in [&rest_flow, &flow] {
        let steps = state["steps"].as_array().unwrap();
        for (id, participant) in expected
            .iter()
            .chain(std::iter::once(&(failed_id, expected[0].1.clone())))
        {
            let step = steps.iter().find(|step| step["id"] == *id).unwrap();
            assert_eq!(&step["participant"], participant, "{step}");
        }
    }
    let before: Value = human
        .get(format!("{base}/api/participants"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(before.as_array().unwrap().len(), 3);
    let reset = human
        .post(format!("{base}/api/campaign/reset"))
        .send()
        .await
        .unwrap();
    assert!(reset.status().is_success(), "{reset:?}");
    let after: Value = human
        .get(format!("{base}/api/participants"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(before, after);
}
