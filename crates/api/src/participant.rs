//! Caller-supplied attribution, never an authenticated principal.

use axum::{
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::Response,
    Json,
};
pub use ran_domain::{Participant, ParticipantKind};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

#[derive(Clone, Default)]
pub struct Participants(Arc<RwLock<Registry>>);

#[derive(Default)]
struct Registry {
    profiles: Vec<Participant>,
    path: Option<PathBuf>,
}

impl Participants {
    pub fn load(path: PathBuf) -> Result<Self, String> {
        let profiles: Vec<Participant> = match std::fs::read(&path) {
            Ok(data) => {
                serde_json::from_slice(&data).map_err(|e| format!("{}: {e}", path.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let mut ids = std::collections::HashSet::new();
        for profile in &profiles {
            if uuid::Uuid::parse_str(&profile.id).is_err() || !ids.insert(profile.id.clone()) {
                return Err("invalid or duplicate participant ID in registry".into());
            }
            let name = profile
                .name
                .as_deref()
                .ok_or("missing participant name in registry")?;
            if validate_name(name)? != name {
                return Err("participant name in registry must be trimmed".into());
            }
        }
        Ok(Self(Arc::new(RwLock::new(Registry {
            profiles,
            path: Some(path),
        }))))
    }

    pub fn list(&self) -> Result<Vec<Participant>, String> {
        Ok(self
            .0
            .read()
            .map_err(|_| "participant registry lock poisoned")?
            .profiles
            .clone())
    }

    pub fn create(&self, name: &str, kind: ParticipantKind) -> Result<Participant, String> {
        let name = validate_name(name)?;
        let mut registry = self
            .0
            .write()
            .map_err(|_| "participant registry lock poisoned")?;
        let profile = Participant {
            id: uuid::Uuid::new_v4().to_string(),
            name: Some(name),
            kind,
        };
        let mut profiles = registry.profiles.clone();
        profiles.push(profile.clone());
        if let Some(path) = &registry.path {
            persist(path, &profiles)?;
        }
        registry.profiles = profiles;
        Ok(profile)
    }

    pub(crate) fn resolve(&self, id: &str) -> Result<Participant, &'static str> {
        self.0
            .read()
            .map_err(|_| "participant registry lock poisoned")?
            .profiles
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .ok_or("unknown participant ID")
    }
}

fn persist(path: &Path, profiles: &[Participant]) -> Result<(), String> {
    use std::io::Write;
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let data = serde_json::to_vec_pretty(profiles).map_err(|e| e.to_string())?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|e| e.to_string())?;
        file.write_all(&data).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        std::fs::rename(&temp, path).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn validate_name(name: &str) -> Result<String, String> {
    if name.chars().any(char::is_control) {
        return Err("participant name must not contain control characters".into());
    }
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err("participant name must contain 1-80 characters".into());
    }
    Ok(name.to_owned())
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ParticipantContext {
    pub participant: Option<Participant>,
}

pub(crate) async fn participant_middleware<S: crate::ApiService>(
    State(service): State<S>,
    mut request: Request,
    next: Next,
) -> Result<Response, (StatusCode, Json<serde_json::Value>)> {
    let headers = request.headers();
    let result = (|| {
        if headers.contains_key("x-ran-participant-kind") {
            return Err("send only X-Ran-Participant-Id, not X-Ran-Participant-Kind");
        }
        let mut values = headers.get_all("x-ran-participant-id").iter();
        let id = values.next();
        if values.next().is_some() {
            return Err("participant headers must not be repeated");
        }
        let participant = id
            .map(|id| {
                let id = id.to_str().map_err(|_| "invalid participant header")?;
                service.participant_store().resolve(id)
            })
            .transpose()?;
        Ok(ParticipantContext { participant })
    })();
    let context = result.map_err(|error| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": error})),
        )
    })?;
    request.extensions_mut().insert(context);
    Ok(next.run(request).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateParticipant {
    name: String,
    kind: ParticipantKind,
}

pub(crate) async fn list<S: crate::ApiService>(
    State(service): State<S>,
) -> Result<Json<Vec<Participant>>, crate::ApiError> {
    service
        .participant_store()
        .list()
        .map(Json)
        .map_err(crate::ApiError::internal)
}

pub(crate) async fn create<S: crate::ApiService>(
    State(service): State<S>,
    Json(input): Json<CreateParticipant>,
) -> Result<(StatusCode, Json<Participant>), crate::ApiError> {
    validate_name(&input.name).map_err(crate::ApiError::bad_request)?;
    let profile = service
        .participant_store()
        .create(&input.name, input.kind)
        .map_err(crate::ApiError::internal)?;
    Ok((StatusCode::CREATED, Json(profile)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_persists_concurrent_creates_and_rejects_bad_files() {
        let path =
            std::env::temp_dir().join(format!("ran-participants-{}.json", uuid::Uuid::new_v4()));
        let registry = Participants::load(path.clone()).unwrap();
        let threads: Vec<_> = (0..12)
            .map(|i| {
                let registry = registry.clone();
                std::thread::spawn(move || {
                    registry
                        .create(&format!(" Agent {i} "), ParticipantKind::Agent)
                        .unwrap()
                })
            })
            .collect();
        let profiles: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(registry.list().unwrap().len(), 12);
        let loaded = Participants::load(path.clone()).unwrap();
        for profile in profiles {
            assert_eq!(loaded.resolve(&profile.id).unwrap(), profile);
        }
        std::fs::write(&path, b"broken").unwrap();
        assert!(Participants::load(path.clone()).is_err());
        let profile = registry.list().unwrap()[0].clone();
        std::fs::write(
            &path,
            serde_json::to_vec(&vec![&profile, &profile]).unwrap(),
        )
        .unwrap();
        assert!(Participants::load(path.clone()).is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn failed_persistence_does_not_register_profiles_and_legacy_records_load() {
        let parent = std::env::temp_dir().join(format!("ran-missing-{}", uuid::Uuid::new_v4()));
        let registry = Participants::load(parent.join("participants.json")).unwrap();
        assert!(registry.create("Alice", ParticipantKind::Human).is_err());
        assert!(registry.list().unwrap().is_empty());
        for name in ["", "   ", "line\nname", &"x".repeat(81)] {
            assert!(registry.create(name, ParticipantKind::Human).is_err());
        }
        let legacy: Participant = serde_json::from_str(r#"{"id":"alice","kind":"human"}"#).unwrap();
        assert_eq!(legacy.name, None);
        assert_eq!(
            serde_json::to_value(legacy).unwrap(),
            serde_json::json!({"id":"alice", "kind":"human"})
        );
    }
}
