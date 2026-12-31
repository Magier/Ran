//! Resolve historical entity references against the current campaign and its
//! recorded aliases, without merging unrelated entities by display name.
use crate::Campaign;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct HistoricalEntity {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub namespace: Option<String>,
}

impl HistoricalEntity {
    fn new(id: String, kind: &str, name: &str, namespace: Option<&str>) -> Self {
        // Old snapshots sometimes retain only a typed entity ID.
        let (prefix, local) = id.rsplit_once('/').unwrap_or_default();
        let fallback = match prefix.rsplit('/').next() {
            Some("sa" | "serviceaccount") => "ServiceAccount",
            Some("pod") => "Pod",
            Some("c2") => "C2",
            Some("node") => "Node",
            Some("ns") => "Namespace",
            _ => "",
        };
        let kind = if kind.is_empty() { fallback } else { kind };
        let name = if name.trim().is_empty() && !fallback.is_empty() {
            local
        } else {
            name.trim()
        };
        let namespace = namespace
            .or_else(|| id.strip_prefix("ns/")?.split_once('/').map(|(ns, _)| ns))
            .map(str::trim)
            .filter(|ns| kind != "Namespace" && !ns.is_empty() && *ns != "?")
            .map(str::to_owned);
        Self {
            kind: kind.into(),
            name: name.into(),
            namespace,
            id,
        }
    }
}

pub struct HistoricalEntities {
    aliases: HashMap<String, String>,
    entities: HashMap<String, HistoricalEntity>,
}

impl HistoricalEntities {
    pub fn new(campaign: &Campaign) -> Self {
        let aliases = campaign.entity_aliases();
        let mut entities = HashMap::new();
        for entity in campaign.get_entities() {
            let id = entity.entity_id().0;
            entities.insert(
                id.clone(),
                HistoricalEntity::new(
                    id,
                    entity.entity_kind(),
                    entity.entity_name(),
                    entity.namespace(),
                ),
            );
        }
        for fact in campaign
            .get_execution_records()
            .iter()
            .flat_map(|r| &r.discovered_entities)
        {
            let id = aliases.get(&fact.id).unwrap_or(&fact.id);
            entities
                .entry(id.clone())
                .or_insert_with(|| HistoricalEntity::new(id.clone(), &fact.kind, &fact.name, None));
        }
        Self { aliases, entities }
    }

    pub fn canonical<'a>(&'a self, id: &'a str) -> &'a str {
        self.aliases.get(id).map(String::as_str).unwrap_or(id)
    }

    pub fn resolve(&self, id: &str) -> HistoricalEntity {
        let key = self.canonical(id.trim());
        self.entities
            .get(key)
            .cloned()
            .unwrap_or_else(|| HistoricalEntity::new(key.into(), "", "", None))
    }
}
