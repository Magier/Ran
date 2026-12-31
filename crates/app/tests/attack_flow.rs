#[path = "../test-support/fixtures.rs"]
mod fixtures;

use campaign::Campaign;
use fixtures::{get, record, router};
use serde_json::{json, Value};

#[tokio::test]
async fn empty_campaign_is_distinct_from_invalid_parameters() {
    let app = router(Campaign::bootstrap_with_knowledge(
        "Test",
        Default::default(),
    ));
    assert_eq!(get(&app, "", 204).await, "");
    get(&app, "?profile=typo", 400).await;
    get(&app, "?unexpected=true", 400).await;
}

#[tokio::test]
async fn exports_attack_flow_profiles() {
    let app = fixtures::attempts();
    let data = get(&app, "", 200).await;
    assert_eq!(data, get(&app, "", 200).await);
    assert!(!data.contains("SENTINEL"));
    assert!(data.contains("echo [redacted]") && data.contains("FORMAT=json"));
    let bundle: Value = serde_json::from_str(&data).unwrap();
    let objects = bundle["objects"].as_array().unwrap();
    let actions: Vec<_> = objects
        .iter()
        .filter(|o| o["type"] == "attack-action")
        .collect();
    let author = objects
        .iter()
        .find(|obj| obj["id"] == objects[0]["created_by_ref"])
        .unwrap();
    assert_eq!(author["type"], "identity");
    assert_eq!(author["name"], "Ran");
    assert_eq!(actions.len(), 3);
    assert!(data.contains("fixture-channel") && data.contains("private-backend"));
    assert!(objects.iter().any(|o| o["type"] == "infrastructure"));
    assert_eq!(
        objects
            .iter()
            .filter(|o| o["type"] == "attack-asset")
            .count(),
        1
    );
    assert_eq!(objects[0]["start_refs"].as_array().unwrap().len(), 3);
    assert_eq!(actions[1]["labels"][0], "ran-partial");
    assert_eq!(actions[2]["labels"][0], "ran-failed");
    for (i, a) in actions.iter().enumerate() {
        assert_eq!(a["technique_id"], "T1059.004");
        assert_eq!(
            a["external_references"][1]["external_id"],
            if i == 1 { "second" } else { "first" }
        );
        assert_eq!(a["asset_refs"], actions[0]["asset_refs"]);
    }
    let ids: std::collections::HashSet<_> =
        objects.iter().map(|o| o["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), objects.len());
    for object in objects {
        for (k, v) in object.as_object().unwrap() {
            if k.ends_with("_ref") {
                assert!(ids.contains(v.as_str().unwrap()));
            }
            if k.ends_with("_refs") {
                for id in v.as_array().unwrap() {
                    assert!(ids.contains(id.as_str().unwrap()));
                }
            }
        }
    }
    let redacted = get(&app, "?profile=redacted-commands", 200).await;
    for forbidden in [
        "SENTINEL",
        "private-host",
        "private-backend",
        "fixture-channel",
        "command_ref",
        "FORMAT",
        "run-1",
        "process--",
    ] {
        assert!(!redacted.contains(forbidden));
    }
}

#[tokio::test]
async fn links_only_unambiguous_created_targets() {
    let mut c = Campaign::bootstrap_with_knowledge("Test", Default::default());
    for i in 1..=5 {
        let mut r = record(i);
        r.ttp_id = "removed".into();
        r.procedure_id.clear();
        if i == 1 || i == 4 {
            r.target_id = "other".into();
            r.discovered_entities = serde_json::from_value(json!([
                {"id":"private-host","name":"host","kind":"System","outcome":"created"},
                {"id":"other","name":"other","kind":"System","outcome":"observed"}
            ]))
            .unwrap();
        }
        if i == 2 {
            r.started_at_ms = 140;
        }
        c.append_execution_record(r);
    }
    let bundle: Value = serde_json::from_str(&get(&router(c), "", 200).await).unwrap();
    let a: Vec<_> = bundle["objects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|o| o["type"] == "attack-action")
        .collect();
    assert_eq!(a[0]["effect_refs"], json!([a[2]["id"]]));
    assert!(a[1..].iter().all(|v| v.get("effect_refs").is_none()));
    assert!(a[0].get("technique_id").is_none());
    assert!(!bundle.to_string().contains("ran-procedure"));
}

#[tokio::test]
async fn failed_and_invalid_creators_never_establish_dependencies() {
    for (success, start, end) in [
        (false, 100, 150),
        (true, 0, 150),
        (true, 150, 100),
        (true, 100, 200),
    ] {
        let mut campaign = Campaign::bootstrap_with_knowledge("Test", Default::default());
        let mut creator = record(1);
        creator.success = success;
        creator.started_at_ms = start;
        creator.completed_at_ms = end;
        creator.discovered_entities = serde_json::from_value(json!([
            {"id":"private-host","name":"host","kind":"System","outcome":"created"}
        ]))
        .unwrap();
        campaign.append_execution_record(creator);
        campaign.append_execution_record(record(2));
        let data = get(&router(campaign), "", 200).await;
        assert!(!data.contains("effect_refs"));
        assert!(data.contains("next-in-timeline"));
    }
}

#[tokio::test]
async fn timeline_connects_independent_attempts_in_dispatch_order() {
    let app = fixtures::timeline();
    let data = get(&app, "?profile=redacted-commands", 200).await;
    assert!(data.contains("private-0"));
    let bundle: Value = serde_json::from_str(&data).unwrap();
    let objects = bundle["objects"].as_array().unwrap();
    let assets: Vec<_> = objects
        .iter()
        .filter(|o| o["type"] == "attack-asset")
        .collect();
    assert_eq!(assets.len(), 6);
    assert!(assets
        .iter()
        .all(|a| a["name"].as_str().unwrap().starts_with("private-")));
    let actions: Vec<_> = objects
        .iter()
        .filter(|o| o["type"] == "attack-action")
        .collect();
    assert_eq!(actions.len(), 8);
    assert!(actions.iter().all(|a| a.get("effect_refs").is_none()));
    let edges: Vec<_> = objects
        .iter()
        .filter(|o| o["relationship_type"] == "next-in-timeline")
        .collect();
    assert_eq!(edges.len(), 7);
    for (edge, pair) in edges.iter().zip([1, 0, 2, 3, 4, 5, 6, 7].windows(2)) {
        assert_eq!(edge["source_ref"], actions[pair[0]]["id"]);
        assert_eq!(edge["target_ref"], actions[pair[1]]["id"]);
    }
}

#[tokio::test]
async fn keeps_service_account_pod_and_c2_names_in_both_profiles() {
    use ran_domain::{C2Server, Entity, Pod, ServiceAccount};
    let mut campaign = Campaign::bootstrap_with_knowledge("Test", Default::default());
    let sa = ServiceAccount::new("reader", "testing");
    let pod = Pod::new("example-pod", "testing");
    let c2 = C2Server::new("Test Controller");
    let mut check = record(1);
    check.auth_identity_id = Some(sa.entity_id().0);
    check.target_id = sa.entity_id().0;
    check.exec_system_id = pod.entity_id().0;
    let mut listener = record(2);
    listener.target_id = c2.entity_id().0;
    listener.exec_system_id = listener.target_id.clone();
    campaign.upsert_entity(sa, campaign::KnowledgeProvenance::Action);
    campaign.upsert_entity(pod, campaign::KnowledgeProvenance::Action);
    campaign.upsert_entity(c2, campaign::KnowledgeProvenance::Action);
    campaign.append_execution_record(check);
    campaign.append_execution_record(listener);
    let app = router(campaign);
    for query in ["?profile=redacted-commands", "?profile=detection"] {
        let data = get(&app, query, 200).await;
        let bundle: Value = serde_json::from_str(&data).unwrap();
        let objects = bundle["objects"].as_array().unwrap();
        let names: Vec<Vec<_>> = objects
            .iter()
            .filter(|o| o["type"] == "attack-action")
            .map(|action| {
                action["asset_refs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|id| {
                        objects.iter().find(|obj| obj["id"] == *id).unwrap()["name"]
                            .as_str()
                            .unwrap()
                    })
                    .collect()
            })
            .collect();
        assert_eq!(names, vec![vec!["reader"], vec!["Test Controller"]]);
        let context = objects
            .iter()
            .find(|o| o["relationship_type"] == "execution-context-for")
            .unwrap();
        let host = objects
            .iter()
            .find(|o| o["id"] == context["source_ref"])
            .unwrap();
        assert_eq!(host["name"], "example-pod");
        assert_eq!(host["description"], "Kind: Pod\nNamespace: testing");
        let description =
            |name: &str| objects.iter().find(|o| o["name"] == name).unwrap()["description"].clone();
        assert_eq!(
            description("reader"),
            "Kind: ServiceAccount\nNamespace: testing"
        );
        assert_eq!(description("Test Controller"), "Kind: C2");
        let action = objects
            .iter()
            .find(|o| o["id"] == context["target_ref"])
            .unwrap();
        assert_eq!(action["type"], "attack-action");
        assert!(action["description"]
            .as_str()
            .unwrap()
            .contains("Target: reader (ServiceAccount)"));
    }
}

#[tokio::test]
async fn aliases_collapse_across_observations_and_hops_without_merging_namesakes() {
    let app = fixtures::aliases();
    for query in ["?profile=detection", "?profile=redacted-commands"] {
        let data = get(&app, query, 200).await;
        let bundle: Value = serde_json::from_str(&data).unwrap();
        let objects = bundle["objects"].as_array().unwrap();
        let actions: Vec<_> = objects
            .iter()
            .filter(|o| o["type"] == "attack-action")
            .collect();
        let pod_id = &actions[1]["asset_refs"][0];
        assert_eq!(
            objects
                .iter()
                .filter(|o| o["type"] == "attack-asset" && o["name"] == "agent-worker-7xcpq")
                .count(),
            2
        );
        let description =
            |id: &Value| objects.iter().find(|o| o["id"] == *id).unwrap()["description"].clone();
        assert_eq!(description(pod_id), "Kind: Pod\nNamespace: first");
        assert_eq!(
            description(&actions[4]["asset_refs"][0]),
            "Kind: Pod\nNamespace: second"
        );
        assert_eq!(
            description(&actions[5]["asset_refs"][0]),
            "Kind: ServiceAccount\nNamespace: first"
        );
        assert_eq!(actions[2]["asset_refs"][0], *pod_id);
        assert_eq!(actions[3]["asset_refs"][0], *pod_id);
        assert_ne!(actions[4]["asset_refs"][0], *pod_id);
        assert_eq!(actions[0]["effect_refs"].as_array().unwrap().len(), 3);
        let contexts: Vec<_> = objects
            .iter()
            .filter(|o| o["relationship_type"] == "execution-context-for")
            .collect();
        assert_eq!(contexts.len(), 1);
        assert_eq!(contexts[0]["source_ref"], *pod_id);
        assert_eq!(contexts[0]["target_ref"], actions[5]["id"]);
        let hops: Vec<_> = objects
            .iter()
            .filter(|o| o["relationship_type"] == "dispatches-to")
            .collect();
        if query.contains("detection") {
            assert_eq!(hops.len(), 1);
            assert_eq!(hops[0]["target_ref"], *pod_id);
        } else {
            assert!(hops.is_empty());
        }
    }
}

async fn export_history(records: &[campaign::ExecutionRecord], query: &str) -> Value {
    let mut campaign = Campaign::bootstrap_with_knowledge("Test", Default::default());
    for r in records {
        campaign.append_execution_record(r.clone());
    }
    serde_json::from_str(&get(&router(campaign), query, 200).await).unwrap()
}

#[tokio::test]
async fn appending_records_preserves_created_for_every_existing_object() {
    let mut first = record(1);
    first.exec_system_id = "distinct-system".into();
    // A long-running action finishes last but started before the first
    // recorded use of its execution system. Keep that system's created time.
    let mut later = record(4);
    later.started_at_ms = 50;
    later.target_id = "new-target".into();
    let records = [first, record(2), later];
    for query in ["", "?profile=redacted-commands"] {
        let before = export_history(&records[..2], query).await;
        let after = export_history(&records, query).await;
        let objects = after["objects"].as_array().unwrap();
        for old in before["objects"].as_array().unwrap() {
            let new = objects.iter().find(|o| o["id"] == old["id"]).unwrap();
            assert_eq!(new["created"], old["created"]);
            if old.get("created").is_some() {
                assert_eq!(new["modified"], "1970-01-01T00:00:00.450Z");
            }
        }
        let last = objects
            .iter()
            .rev()
            .find(|o| o["type"] == "attack-action")
            .unwrap();
        assert_eq!(last["created"], "1970-01-01T00:00:00.050Z");
        let target = objects
            .iter()
            .find(|o| o["id"] == last["asset_refs"][0])
            .unwrap();
        assert_eq!(target["created"], last["created"]);
    }
}

#[tokio::test]
async fn redacted_ids_use_recorded_identity_even_without_timestamps() {
    let query = "?profile=redacted-commands";
    let mut first = record(1);
    first.started_at_ms = 0;
    first.completed_at_ms = 0;
    let a = export_history(&[first.clone(), record(3)], query).await;
    let b = export_history(&[first.clone(), record(2), record(3)], query).await;
    let last_id = |bundle: &Value| {
        bundle["objects"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|o| o["type"] == "attack-action")
            .unwrap()["id"]
            .clone()
    };
    assert_eq!(last_id(&a), last_id(&b));
    let untimed = export_history(std::slice::from_ref(&first), query).await;
    assert_eq!(
        untimed,
        export_history(std::slice::from_ref(&first), query).await
    );
    assert_eq!(untimed["objects"][0]["created"], "1970-01-01T00:00:00.000Z");
    first.id = "different-campaign".into();
    let other = export_history(&[first], query).await;
    assert_ne!(untimed["objects"][0]["id"], other["objects"][0]["id"]);
    assert!(!other.to_string().contains("different-campaign"));
}
