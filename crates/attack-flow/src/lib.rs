//! Write-only Attack Flow 2.0 projection. Callers supply report-safe observations.
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const EXTENSION: &str = "extension-definition--fb9c968a-745b-4ade-9b25-c324172197f4";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Partial,
    Failed,
}

impl std::fmt::Display for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Success => "success",
            Self::Partial => "partial",
            Self::Failed => "failed",
        })
    }
}

pub struct Observation {
    /// Profile-scoped recorded ID, used only to derive UUIDs. The public
    /// execution reference below can be a redacted alias.
    pub execution_key: String,
    pub execution: String,
    pub ttp: String,
    pub procedure: String,
    pub name: String,
    pub tactic: String,
    pub techniques: Vec<String>,
    pub outcome: Outcome,
    pub start: u64,
    pub end: u64,
    pub target: Asset,
    pub system: Asset,
    pub identity: Option<Asset>,
    pub command: Option<String>,
    pub arguments: Vec<String>,
    pub route: Vec<Hop>,
    /// Index of the earlier execution that established the required asset.
    pub parent: Option<usize>,
}

pub struct Asset {
    /// Internal deduplication key, never serialized.
    pub key: String,
    pub name: String,
    pub kind: String,
    pub namespace: Option<String>,
}

pub struct Hop {
    pub from: Asset,
    pub to: Asset,
    pub channel: String,
}

fn execution_time(ms: u64) -> Option<String> {
    if ms == 0 {
        return None;
    }
    DateTime::from_timestamp_millis(i64::try_from(ms).ok()?).map(timestamp)
}

fn timestamp(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

// Use append order for first sighting. A later completion can have an
// earlier start and must not backdate an already exported object.
fn first_seen(o: &Observation) -> String {
    execution_time(o.start)
        .or_else(|| execution_time(o.end))
        .unwrap_or_else(|| timestamp(DateTime::UNIX_EPOCH))
}

struct Writer {
    modified: String,
    namespace: Uuid,
    objects: Vec<Value>,
    endpoints: HashMap<String, String>,
    infrastructure: HashSet<String>,
    routes: HashSet<(String, String, String)>,
}

impl Writer {
    fn id(&self, kind: &str, key: &Value) -> String {
        let name = json!([kind, key]).to_string();
        format!("{kind}--{}", Uuid::new_v5(&self.namespace, name.as_bytes()))
    }

    fn object(&self, kind: &str, key: &Value, created: &str) -> Value {
        let mut v = json!({"type":kind,"id":self.id(kind, key),"spec_version":"2.1",
            "created":created,"modified":self.modified});
        if kind.starts_with("attack-") {
            v["extensions"] = json!({(EXTENSION):{"extension_type":"new-sdo"}});
        }
        v
    }

    fn endpoint(&mut self, asset: &Asset, created: &str) -> String {
        if let Some(id) = self.endpoints.get(&asset.key) {
            return id.clone();
        }
        let infrastructure = self.infrastructure.contains(asset.key.as_str());
        let mut v = self.object(
            if infrastructure {
                "infrastructure"
            } else {
                "attack-asset"
            },
            &json!(asset.key),
            created,
        );
        v["name"] = json!(asset.name);
        v["description"] = match &asset.namespace {
            Some(ns) => json!(format!("Kind: {}\nNamespace: {ns}", asset.kind)),
            None => json!(format!("Kind: {}", asset.kind)),
        };
        let reference = v["id"].as_str().unwrap().to_owned();
        if infrastructure {
            v["infrastructure_types"] = json!(["command-and-control"]);
        }
        self.endpoints.insert(asset.key.clone(), reference.clone());
        self.objects.push(v);
        reference
    }

    fn action(&mut self, o: &Observation, occurrence: usize) -> Value {
        let created = first_seen(o);
        let mut v = self.object(
            "attack-action",
            &json!([o.execution_key, o.start, occurrence]),
            &created,
        );
        v["name"] = json!(o.name);
        v["labels"] = json!([format!("ran-{}", o.outcome)]);
        v["description"] = json!(description(o));
        let refs = external_references(o);
        if !refs.is_empty() {
            v["external_references"] = json!(refs);
        }
        if !o.tactic.is_empty() {
            v["tactic_id"] = json!(o.tactic);
        }
        if let Some(technique) = primary_technique(&o.techniques) {
            v["technique_id"] = json!(technique);
        }
        if let Some(start) = execution_time(o.start) {
            v["execution_start"] = json!(start);
        }
        if let Some(end) = execution_time(o.end).filter(|_| o.end >= o.start) {
            v["execution_end"] = json!(end);
        }
        self.attach_context(&mut v, o, &created);
        v
    }

    fn attach_context(&mut self, v: &mut Value, o: &Observation, created: &str) {
        // Builder draws all asset_refs as indistinguishable outgoing arrows.
        // Reserve that direction for the subject. Execution context points in.
        if !o.target.key.is_empty() {
            v["asset_refs"] = json!([self.endpoint(&o.target, created)]);
        }
        if !o.system.key.is_empty() && o.system.key != o.target.key {
            let system = self.endpoint(&o.system, created);
            let mut context = self.object(
                "relationship",
                &json!(["execution-context-for", system, v["id"]]),
                created,
            );
            context["source_ref"] = json!(system);
            context["target_ref"] = v["id"].clone();
            context["relationship_type"] = json!("execution-context-for");
            context["description"] = json!("Recorded execution system. Delivery unconfirmed.");
            self.objects.push(context);
        }
        if let Some(line) = &o.command {
            let process = self.id("process", &v["id"]);
            self.objects
                .push(json!({"type":"process","spec_version":"2.1","id":process,
                "command_line":line}));
            v["command_ref"] = json!(process);
        }
        self.add_route(&o.route, created);
    }

    fn add_route(&mut self, route: &[Hop], created: &str) {
        for hop in route {
            let source = self.endpoint(&hop.from, created);
            let target = self.endpoint(&hop.to, created);
            if source == target
                || !self
                    .routes
                    .insert((source.clone(), target.clone(), hop.channel.clone()))
            {
                continue;
            }
            let mut relation = self.object(
                "relationship",
                &json!(["dispatches-to", source, target, hop.channel]),
                created,
            );
            relation["source_ref"] = json!(source);
            relation["target_ref"] = json!(target);
            relation["relationship_type"] = json!("dispatches-to");
            relation["description"] = json!(format!(
                "Dispatch route via {}. Delivery unconfirmed.",
                hop.channel
            ));
            self.objects.push(relation);
        }
    }
}

fn description(o: &Observation) -> String {
    let mut description = format!("Recorded outcome: {}.", o.outcome);
    if !o.target.key.is_empty() {
        description.push_str(&format!(" Target: {} ({}).", o.target.name, o.target.kind));
    }
    if !o.system.key.is_empty() && o.system.key != o.target.key {
        description.push_str(&format!(
            " Execution system: {} ({}).",
            o.system.name, o.system.kind
        ));
    }
    if let Some(identity) = o.identity.as_ref().filter(|a| a.key != o.target.key) {
        description.push_str(&format!(
            " Selected identity: {} ({}).",
            identity.name, identity.kind
        ));
    }
    if !o.arguments.is_empty() {
        description.push_str(&format!(" Sanitized arguments: {}", o.arguments.join(", ")));
    }
    description
}

// Only choose a primary ID when it uniquely refines every other ID.
fn primary_technique(ids: &[String]) -> Option<&str> {
    match ids {
        [one] => Some(one),
        [a, b] if a.split_once('.').is_some_and(|(base, _)| base == b) => Some(a),
        [a, b] if b.split_once('.').is_some_and(|(base, _)| base == a) => Some(b),
        _ => None,
    }
}

fn external_references(o: &Observation) -> Vec<Value> {
    let mut refs = vec![];
    for (source, value) in [
        ("ran-ttp", &o.ttp),
        ("ran-procedure", &o.procedure),
        ("ran-execution", &o.execution),
    ] {
        if !value.is_empty() {
            refs.push(json!({"source_name":source,"external_id":value}));
        }
    }
    // Attack Flow has one technique slot. Retain all classifications
    // without pretending one is primary when the Armory declares several.
    if o.techniques.len() > 1 {
        for technique in &o.techniques {
            refs.push(json!({"source_name":"mitre-attack","external_id":technique}));
        }
    }
    refs
}

pub fn bundle(observations: &[Observation]) -> Option<Value> {
    let first = observations.first()?;
    // Use the recorded snapshot time so exporting unchanged history is repeatable.
    let created = first_seen(first);
    let modified = observations
        .iter()
        .flat_map(|o| [o.start, o.end])
        .filter_map(execution_time)
        .max()
        .unwrap_or_else(|| created.clone());
    let scope = json!(["ran:attack-flow", first.execution_key, first.start]);
    let namespace = Uuid::new_v5(&Uuid::NAMESPACE_URL, scope.to_string().as_bytes());
    // An action's asset_refs must point at attack-asset objects. A backend
    // that is also a target therefore has one asset representation everywhere.
    let mut infrastructure: HashSet<_> = observations
        .iter()
        .filter_map(|o| o.route.first())
        .map(|h| h.from.key.clone())
        .collect();
    for o in observations {
        infrastructure.remove(o.target.key.as_str());
    }
    let mut writer = Writer {
        modified,
        namespace,
        objects: vec![],
        endpoints: HashMap::new(),
        infrastructure,
        routes: HashSet::new(),
    };
    let mut flow = writer.object("attack-flow", &Value::Null, &created);
    flow["name"] = json!("Ran campaign");
    flow["scope"] = json!("campaign");
    let mut author = writer.object("identity", &json!("Ran"), &created);
    author["name"] = json!("Ran");
    author["identity_class"] = json!("system");
    flow["created_by_ref"] = author["id"].clone();
    writer.objects.push(author);
    // Distinguish duplicate or missing historical IDs without tying
    // unrelated actions to their position in the report.
    let mut occurrences = HashMap::new();
    let mut actions = Vec::with_capacity(observations.len());
    for o in observations {
        let count = occurrences.entry((&o.execution_key, o.start)).or_insert(0);
        actions.push(writer.action(o, *count));
        *count += 1;
    }
    let roots = link_timeline(&mut writer, observations, &mut actions);
    let failures = observations
        .iter()
        .filter(|o| o.outcome == Outcome::Failed)
        .count();
    let missing = observations
        .iter()
        .filter(|o| o.techniques.is_empty())
        .count();
    flow["description"] = json!(format!(
        "{} executions, {} independent starts, {failures} failed, {missing} without a technique ID. Next-in-timeline links show order only. Routes describe dispatch, not confirmed delivery.",
        actions.len(), roots.len()
    ));
    flow["start_refs"] = json!(roots);
    let flow_id = json!([flow["id"], writer.modified, actions.len()]);
    writer.objects.insert(0, flow);
    writer.objects.extend(actions);
    Some(json!({"type":"bundle","id":writer.id("bundle", &flow_id),"objects":writer.objects}))
}

fn link_timeline(
    writer: &mut Writer,
    observations: &[Observation],
    actions: &mut [Value],
) -> Vec<Value> {
    // Builder draws STIX relationships, but ignores the flow's start_refs.
    // Give each root after the first one incoming timeline link. An effect
    // already connects a child to the diagram, so it needs no second edge.
    let mut order: Vec<_> = (0..observations.len()).collect();
    order.sort_by_key(|&i| (observations[i].start == 0, observations[i].start));
    let mut roots = vec![];
    let mut previous: Option<usize> = None;
    let mut effects = vec![Vec::new(); actions.len()];
    for i in order {
        let o = &observations[i];
        let action = actions[i]["id"].clone();
        if let Some(children) = o.parent.and_then(|p| effects.get_mut(p)) {
            children.push(action);
        } else {
            if let Some(prev) = previous {
                let mut link = writer.object(
                    "relationship",
                    &json!(["next-in-timeline", actions[prev]["id"], action]),
                    &first_seen(&observations[prev.max(i)]),
                );
                link["source_ref"] = actions[prev]["id"].clone();
                link["target_ref"] = action.clone();
                link["relationship_type"] = json!("next-in-timeline");
                link["description"] = json!("Adjacent in dispatch order only. Executions may overlap. No dependency is implied.");
                writer.objects.push(link);
            }
            roots.push(action);
        }
        previous = Some(i);
    }
    for (action, children) in actions.iter_mut().zip(effects) {
        if !children.is_empty() {
            action["effect_refs"] = Value::Array(children);
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_requires_unambiguous_refinement() {
        let parent = String::from("T1059");
        let sub = String::from("T1059.004");
        for ids in [[parent.clone(), sub.clone()], [sub.clone(), parent]] {
            assert_eq!(primary_technique(&ids), Some("T1059.004"));
        }
        assert_eq!(primary_technique(&[sub, "T1059.001".into()]), None);
    }

    fn asset(key: &str) -> Asset {
        Asset {
            key: key.into(),
            name: key.into(),
            kind: "System".into(),
            namespace: None,
        }
    }

    #[test]
    fn repeatable_bundle_reuses_backend_target_and_keeps_multiple_techniques() {
        let observation = Observation {
            execution_key: "test-one".into(),
            execution: "one".into(),
            ttp: "fixture".into(),
            procedure: "p".into(),
            name: "Fixture".into(),
            tactic: String::new(),
            techniques: vec!["T1000".into(), "T1001".into()],
            outcome: Outcome::Success,
            start: 100,
            end: 90,
            target: asset("same"),
            system: asset("host"),
            identity: None,
            command: None,
            arguments: vec![],
            route: vec![Hop {
                from: asset("same"),
                to: asset("host"),
                channel: "test".into(),
            }],
            parent: None,
        };
        let render = || bundle(std::slice::from_ref(&observation)).unwrap();
        let bundle = render();
        assert_eq!(bundle, render());
        let objects = bundle["objects"].as_array().unwrap();
        let same: Vec<_> = objects.iter().filter(|o| o["name"] == "same").collect();
        assert_eq!(same.len(), 1);
        assert_eq!(same[0]["type"], "attack-asset");
        let action = objects
            .iter()
            .find(|o| o["type"] == "attack-action")
            .unwrap();
        assert_eq!(action["asset_refs"][0], same[0]["id"]);
        assert_eq!(action["created"], "1970-01-01T00:00:00.100Z");
        assert!(action.get("execution_end").is_none());
        assert!(action.get("technique_id").is_none());
        let ids: Vec<_> = action["external_references"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["source_name"] == "mitre-attack")
            .map(|r| r["external_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["T1000", "T1001"]);
    }
}
