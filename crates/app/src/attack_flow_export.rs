//! Project completed campaign observations for a read-only Attack Flow export.
mod redaction;

use api::AttackFlowProfile;
use armory::Armory;
use attack_flow::{Asset, Hop, Observation, Outcome};
use campaign::{historical_entities::HistoricalEntities, Campaign, ExecutionRecord, FactOutcome};
use std::collections::HashMap;

struct Assets {
    history: HistoricalEntities,
    fallback_names: HashMap<String, String>,
    profile: AttackFlowProfile,
}

impl Assets {
    fn resolve(&mut self, id: &str, role: &str) -> Asset {
        let entity = self.history.resolve(id);
        let name = if !entity.name.is_empty() {
            entity.name
        } else {
            match self.profile {
                AttackFlowProfile::Detection => entity.id.clone(),
                AttackFlowProfile::RedactedCommands => {
                    let n = self.fallback_names.len() + 1;
                    self.fallback_names
                        .entry(entity.id.clone())
                        .or_insert_with(|| format!("{role} {n}"))
                        .clone()
                }
            }
        };
        Asset {
            key: entity.id,
            name,
            namespace: entity.namespace,
            kind: if entity.kind.is_empty() {
                role.to_owned()
            } else {
                entity.kind
            },
        }
    }
}

fn eligible(r: &ExecutionRecord) -> bool {
    !r.is_cleanup && r.dispatched.unwrap_or(r.success)
}

struct Projection<'a> {
    campaign: &'a Campaign,
    armory: &'a Armory,
    assets: Assets,
}

impl Projection<'_> {
    fn route(&mut self, id: &str) -> Vec<Hop> {
        self.campaign
            .command_traversal(id)
            .into_iter()
            .flat_map(|t| &t.hops)
            .map(|hop| Hop {
                from: self.assets.resolve(&hop.from_id, "Backend"),
                to: self.assets.resolve(&hop.to_id, "System"),
                channel: hop.relation.clone(),
            })
            .collect()
    }

    fn observation(&mut self, record: &ExecutionRecord, index: usize) -> Observation {
        let techniques = self
            .armory
            .get_ttp(&record.ttp_id)
            .map(|ttp| ttp.techniques.ids().to_vec())
            .unwrap_or_default();
        let (execution, route, command, arguments) = match self.assets.profile {
            AttackFlowProfile::Detection => (
                record.id.clone(),
                self.route(&record.id),
                redaction::command(&record.command),
                redaction::arguments(&record.args),
            ),
            AttackFlowProfile::RedactedCommands => {
                (format!("execution-{}", index + 1), vec![], None, vec![])
            }
        };
        let outcome = match (record.success, record.partial) {
            (false, _) => Outcome::Failed,
            (true, true) => Outcome::Partial,
            (true, false) => Outcome::Success,
        };
        let scope = match self.assets.profile {
            AttackFlowProfile::Detection => "detection",
            AttackFlowProfile::RedactedCommands => "redacted-commands",
        };
        Observation {
            execution_key: format!("{scope}:{}", record.id),
            execution,
            route,
            command,
            arguments,
            techniques,
            outcome,
            name: if record.ttp_name.trim().is_empty() {
                "Recorded action".into()
            } else {
                record.ttp_name.clone()
            },
            ttp: record.ttp_id.clone(),
            procedure: record.procedure_id.clone(),
            tactic: record.tactic.clone(),
            identity: record
                .auth_identity_id
                .as_deref()
                .map(|id| self.assets.resolve(id, "Identity"))
                .filter(|a| a.kind == "ServiceAccount"),
            target: self.assets.resolve(&record.target_id, "Target"),
            system: self
                .assets
                .resolve(&record.exec_system_id, "Execution system"),
            start: record.started_at_ms,
            end: record.completed_at_ms,
            parent: None,
        }
    }
}

pub(super) fn project(
    campaign: &Campaign,
    armory: &Armory,
    profile: AttackFlowProfile,
) -> Vec<Observation> {
    let mut projection = Projection {
        campaign,
        armory,
        assets: Assets {
            history: HistoricalEntities::new(campaign),
            fallback_names: HashMap::new(),
            profile,
        },
    };
    let mut creators: HashMap<String, Option<usize>> = HashMap::new();
    let mut observations: Vec<Observation> = Vec::new();
    for record in campaign
        .get_execution_records()
        .iter()
        .filter(|r| eligible(r))
    {
        let index = observations.len();
        let mut observation = projection.observation(record, index);
        observation.parent = creators
            .get(&observation.target.key)
            .copied()
            .flatten()
            .filter(|&parent| {
                // Only prior records can be in creators. Never infer causation
                // from overlapping executions or missing timestamps.
                let prior = &observations[parent];
                prior.start > 0 && prior.end >= prior.start && prior.end < observation.start
            });
        observations.push(observation);
        for fact in &record.discovered_entities {
            if fact.outcome != FactOutcome::Created || fact.id.is_empty() {
                continue;
            }
            let key = projection.assets.history.canonical(&fact.id);
            creators
                .entry(key.to_owned())
                .and_modify(|previous| {
                    if *previous != Some(index) {
                        *previous = None;
                    }
                })
                .or_insert(record.success.then_some(index));
        }
    }
    observations
}
