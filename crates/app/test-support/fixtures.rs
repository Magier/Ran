use axum::{
    body::{to_bytes, Body},
    http::Request,
};
use campaign::{Campaign, ExecutionRecord};
use serde_json::json;
use std::sync::{Arc, RwLock};
use tower::ServiceExt;

pub fn record(i: u64) -> ExecutionRecord {
    serde_json::from_value(json!({
        "id":format!("run-{i}"), "ttp_id":"fixture", "ttp_name":"Fixture",
        "target_id":"private-host","exec_system_id":"private-host","tactic":"Discovery",
        "procedure_id":if i==2 {"second"} else {"first"},
        "command":"echo SENTINEL --token=SENTINEL","args":{"PASSWORD":"SENTINEL","FORMAT":"json"},
        "success":true,"dispatched":true,"exit_code":0,"results":["SENTINEL"],
        "fail_reason":"SENTINEL","reasoning":"SENTINEL","started_at_ms":100*i,"completed_at_ms":100*i+50
    })).unwrap()
}

pub fn router(campaign: Campaign) -> axum::Router {
    let (c2, _, _) = c2::C2Manager::new(8, None, Default::default());
    let mut ttp = armory::Ttp::new("fixture", "Fixture", "Discovery");
    ttp.techniques = vec!["Name".into(), "T1059".into(), "T1059.004".into()].into();
    let state = app::AppState::new(
        None,
        Arc::new(RwLock::new(campaign)),
        c2,
        armory::Armory::from_ttps(vec![ttp]),
        Default::default(),
        Default::default(),
        Default::default(),
        None,
        false,
        false,
        "Test".into(),
        Default::default(),
        campaign::CampaignEventBus::new(8),
        "plans".into(),
        kubetier::Catalog::embedded(),
    );
    api::router_with_sse(state)
}

pub async fn get(router: &axum::Router, query: &str, status: u16) -> String {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/attack-flow{query}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), status);
    if status == 200 || status == 204 {
        assert_eq!(response.headers()["cache-control"], "no-store");
    }
    String::from_utf8(
        to_bytes(response.into_body(), 1_000_000)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}

pub fn attempts() -> axum::Router {
    let mut c = Campaign::bootstrap_with_knowledge("Test", Default::default());
    for i in 1..=6 {
        let mut r = record(i);
        match i {
            2 => r.partial = true,
            3 => r.success = false,
            4 => r.is_cleanup = true,
            5 => {
                r.success = false;
                r.dispatched = Some(false);
            }
            6 => {
                r.success = false;
                r.dispatched = None;
            }
            _ => {}
        }
        c.append_execution_record(r);
    }
    let mut snapshot = serde_json::to_value(c).unwrap();
    snapshot["command_traversals"] = json!({"run-3":{
        "hops":[{"from_id":"private-backend","to_id":"private-host","relation":"fixture-channel",
                 "command":"SENTINEL","envelope":"SENTINEL","embedded_command":"SENTINEL"}],
        "inner_command":"SENTINEL"
    }});
    router(serde_json::from_value(snapshot).unwrap())
}
pub fn timeline() -> axum::Router {
    use ran_domain::Entity;
    let mut campaign = Campaign::bootstrap_with_knowledge("Test", Default::default());
    let mut targets = Vec::new();
    for i in 0..6 {
        let pod = ran_domain::Pod::new(format!("private-{i}"), "default");
        targets.push(pod.entity_id().0);
        campaign.upsert_entity(pod, campaign::KnowledgeProvenance::Action);
    }
    // Completion order differs from dispatch order. Include a tie and a failed probe.
    for i in [2, 1, 3, 4, 5, 6, 7, 8] {
        let mut r = record(i);
        r.target_id = targets[(i as usize - 1) % 6].clone();
        r.exec_system_id = if i <= 3 {
            targets[i as usize].clone()
        } else {
            r.target_id.clone()
        };
        r.success = i != 3;
        if i == 1 {
            r.completed_at_ms = 290;
        }
        if i == 5 {
            r.started_at_ms = 400;
        }
        campaign.append_execution_record(r);
    }
    router(campaign)
}
pub fn aliases() -> axum::Router {
    use ran_domain::{Entity, EntityId, Pod};
    let mut c = Campaign::bootstrap_with_knowledge("Test", Default::default());
    let system = EntityId::new("system/agent-worker-7xcpq");
    let provisional = EntityId::new("ns/?/pod/agent-worker-7xcpq");
    let pod = Pod::new("agent-worker-7xcpq", "first");
    let other = Pod::new("agent-worker-7xcpq", "second");
    let resolved = pod.entity_id();
    c.record_entity_alias(&system, &provisional);
    c.record_entity_alias(&provisional, &resolved);
    let mut create = record(1);
    create.target_id = "c2/controller".into();
    create.exec_system_id = create.target_id.clone();
    create.discovered_entities = serde_json::from_value(json!([{
        "id":system.0,"name":"provisional","kind":"UnknownSystem","outcome":"created"
    }]))
    .unwrap();
    c.append_execution_record(create);
    for (i, key) in [&system, &provisional, &resolved, &other.entity_id()]
        .iter()
        .enumerate()
    {
        let mut r = record(i as u64 + 2);
        r.target_id = key.0.clone();
        r.exec_system_id = if i < 3 {
            system.0.clone()
        } else {
            key.0.clone()
        };
        c.append_execution_record(r);
    }
    let mut check = record(6);
    check.ttp_name = "Check Token Permissions".into();
    check.exec_system_id = system.0.clone();
    check.target_id = "ns/first/sa/reader".into();
    check.auth_identity_id = Some(check.target_id.clone());
    c.append_execution_record(check);
    c.upsert_entity(pod, campaign::KnowledgeProvenance::Action);
    c.upsert_entity(other, campaign::KnowledgeProvenance::Action);
    let mut snapshot = serde_json::to_value(c).unwrap();
    for (run, key) in [("run-2", &provisional), ("run-6", &resolved)] {
        snapshot["command_traversals"][run] = json!({"hops":[{
            "from_id":"c2/controller","to_id":key.0,"relation":"example","command":"SENTINEL"
        }],"inner_command":"SENTINEL"});
    }
    router(serde_json::from_value(snapshot).unwrap())
}
