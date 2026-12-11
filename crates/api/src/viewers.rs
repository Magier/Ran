use serde::Serialize;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::broadcast;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Viewer {
    pub viewer_id: String,
    pub label: String,
}

struct Entry {
    viewer: Viewer,
    connections: usize,
    generation: u64,
    present: bool,
    announced: bool,
}
struct Registry {
    entries: BTreeMap<String, Entry>,
    next_anonymous: usize,
}
struct Inner {
    registry: Mutex<Registry>,
    events: broadcast::Sender<crate::sse::SseEnvelope>,
    grace: Duration,
}

#[derive(Clone)]
pub struct ViewerPresence(Arc<Inner>);

impl Default for ViewerPresence {
    fn default() -> Self {
        Self::new(Duration::from_secs(10))
    }
}

impl ViewerPresence {
    pub fn new(grace: Duration) -> Self {
        Self(Arc::new(Inner {
            registry: Mutex::new(Registry {
                entries: BTreeMap::new(),
                next_anonymous: 0,
            }),
            events: broadcast::channel(256).0,
            grace,
        }))
    }

    pub(crate) fn connect(
        &self,
        key: String,
        label: Option<String>,
    ) -> (
        Connection,
        Vec<Viewer>,
        broadcast::Receiver<crate::sse::SseEnvelope>,
    ) {
        let mut registry = self
            .0
            .registry
            .lock()
            .expect("viewer registry lock poisoned");
        let rx = self.0.events.subscribe();
        if !registry.entries.contains_key(&key) {
            let label = label.unwrap_or_else(|| {
                registry.next_anonymous += 1;
                format!("Anonymous {}", registry.next_anonymous)
            });
            registry.entries.insert(
                key.clone(),
                Entry {
                    viewer: Viewer {
                        viewer_id: key.clone(),
                        label,
                    },
                    connections: 0,
                    generation: 0,
                    present: false,
                    announced: false,
                },
            );
        }
        let entry = registry.entries.get_mut(&key).unwrap();
        entry.connections += 1;
        entry.generation += 1;
        entry.present = true;
        let snapshot = registry
            .entries
            .values()
            .filter(|e| e.present)
            .map(|e| e.viewer.clone())
            .collect();
        (
            Connection {
                presence: self.clone(),
                key,
            },
            snapshot,
            rx,
        )
    }

    fn send(&self, event: &str, viewer: &Viewer) {
        let data = serde_json::json!({"type": event, "data": viewer}).to_string();
        let _ = self.0.events.send(crate::sse::SseEnvelope {
            event: event.to_owned(),
            data,
        });
    }
}

pub(crate) struct Connection {
    presence: ViewerPresence,
    key: String,
}
impl Connection {
    pub(crate) fn announce(&self) {
        let mut registry = self
            .presence
            .0
            .registry
            .lock()
            .expect("viewer registry lock poisoned");
        let entry = registry.entries.get_mut(&self.key).unwrap();
        if !entry.announced {
            entry.announced = true;
            self.presence.send("viewer-joined", &entry.viewer);
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let presence = self.presence.clone();
        let key = self.key.clone();
        let generation = {
            let mut registry = presence
                .0
                .registry
                .lock()
                .expect("viewer registry lock poisoned");
            let entry = registry.entries.get_mut(&key).unwrap();
            entry.connections -= 1;
            if entry.connections != 0 {
                return;
            }
            entry.generation
        };
        tokio::spawn(async move {
            tokio::time::sleep(presence.0.grace).await;
            let mut registry = presence
                .0
                .registry
                .lock()
                .expect("viewer registry lock poisoned");
            let entry = registry.entries.get_mut(&key).unwrap();
            if entry.connections == 0 && entry.generation == generation && entry.present {
                entry.present = false;
                if entry.announced {
                    entry.announced = false;
                    presence.send("viewer-left", &entry.viewer);
                }
            }
        });
    }
}
