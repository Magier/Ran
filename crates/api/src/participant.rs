//! Caller-supplied attribution, never an authenticated principal.

use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::Response,
    Json,
};
use serde::Serialize;

pub use ran_domain::{Participant, ParticipantKind};

/// Missing labels remain unidentified for compatibility with existing clients.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ParticipantContext {
    pub participant: Option<Participant>,
}

impl ParticipantContext {
    fn from_headers(headers: &HeaderMap) -> Result<Self, &'static str> {
        let read = |name| -> Result<Option<&str>, &'static str> {
            let mut values = headers.get_all(name).iter();
            let value = values.next();
            if values.next().is_some() {
                return Err("participant headers must not be repeated");
            }
            value
                .map(|v| v.to_str().map_err(|_| "invalid participant header"))
                .transpose()
        };
        let id = read("x-ran-participant-id")?;
        let kind = read("x-ran-participant-kind")?;
        match (id, kind) {
            (None, None) => Ok(Self::default()),
            (Some(id), Some(kind)) => {
                if id.is_empty()
                    || id.len() > 128
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._:@-".contains(&b))
                {
                    return Err("participant ID must be 1-128 ASCII letters, digits, or ._:@-");
                }
                let kind = match kind {
                    "human" => ParticipantKind::Human,
                    "agent" => ParticipantKind::Agent,
                    _ => return Err("participant kind must be human or agent"),
                };
                Ok(Self {
                    participant: Some(Participant {
                        id: id.to_owned(),
                        kind,
                    }),
                })
            }
            _ => Err("supply both X-Ran-Participant-Id and X-Ran-Participant-Kind"),
        }
    }
}

pub(crate) async fn participant_middleware(
    mut request: Request,
    next: Next,
) -> Result<Response, (StatusCode, Json<serde_json::Value>)> {
    let context = ParticipantContext::from_headers(request.headers()).map_err(|error| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": error })),
        )
    })?;
    request.extensions_mut().insert(context);
    Ok(next.run(request).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::HeaderValue, routing::get, Extension, Router};

    async fn inspect_participant(
        Extension(context): Extension<ParticipantContext>,
    ) -> Json<ParticipantContext> {
        Json(context)
    }
    use serde_json::{json, Value};

    fn labels(id: &str, kind: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-ran-participant-id", id.parse().unwrap());
        headers.insert("x-ran-participant-kind", kind.parse().unwrap());
        headers
    }

    #[test]
    fn validates_labels_without_treating_credentials_as_participants() {
        assert_eq!(
            ParticipantContext::from_headers(&HeaderMap::new()),
            Ok(ParticipantContext::default())
        );
        for kind in ["human", "agent"] {
            let context = ParticipantContext::from_headers(&labels("alice._:@-123", kind)).unwrap();
            assert_eq!(context.participant.unwrap().id, "alice._:@-123");
        }
        assert!(ParticipantContext::from_headers(&labels(&"a".repeat(128), "human")).is_ok());
        for id in [
            "".to_owned(),
            "a".repeat(129),
            "has space".to_owned(),
            "a/b".to_owned(),
        ] {
            assert!(ParticipantContext::from_headers(&labels(&id, "human")).is_err());
        }
        for kind in ["", "Human", "serviceaccount", "robot"] {
            assert!(ParticipantContext::from_headers(&labels("alice", kind)).is_err());
        }
        for missing in ["x-ran-participant-id", "x-ran-participant-kind"] {
            let mut headers = labels("alice", "human");
            headers.remove(missing);
            assert!(ParticipantContext::from_headers(&headers).is_err());
        }
        for repeated in ["x-ran-participant-id", "x-ran-participant-kind"] {
            let mut headers = labels("alice", "human");
            let value = headers[repeated].clone();
            headers.append(repeated, value);
            assert!(ParticipantContext::from_headers(&headers).is_err());
        }
        let mut headers = labels("alice", "human");
        headers.insert(
            "x-ran-participant-id",
            HeaderValue::from_bytes(&[0xff]).unwrap(),
        );
        assert!(ParticipantContext::from_headers(&headers).is_err());

        let mut credentials = HeaderMap::new();
        credentials.insert(
            "authorization",
            "Bearer kubernetes-service-account-token".parse().unwrap(),
        );
        credentials.insert(
            "impersonate-user",
            "system:serviceaccount:default:runner".parse().unwrap(),
        );
        assert_eq!(
            ParticipantContext::from_headers(&credentials),
            Ok(ParticipantContext::default())
        );
    }

    #[tokio::test]
    async fn simultaneous_http_clients_keep_request_scoped_identity() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let router = Router::new()
            .route("/test/participant", get(inspect_participant))
            .layer(axum::middleware::from_fn(participant_middleware));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/test/participant", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let human = reqwest::Client::builder()
            .default_headers(labels("alice", "human"))
            .build()
            .unwrap();
        let agent = reqwest::Client::builder()
            .default_headers(labels("agent-123", "agent"))
            .build()
            .unwrap();
        let unidentified = reqwest::Client::new();
        let fetch = |client: reqwest::Client, url: String| async move {
            let response = client.get(url).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap()
        };
        for _ in 0..3 {
            let (human_result, agent_result, unidentified_result) = tokio::join!(
                fetch(human.clone(), url.clone()),
                fetch(agent.clone(), url.clone()),
                fetch(unidentified.clone(), url.clone()),
            );
            assert_eq!(
                human_result,
                json!({"participant": {"id": "alice", "kind": "human"}})
            );
            assert_eq!(
                agent_result,
                json!({"participant": {"id": "agent-123", "kind": "agent"}})
            );
            assert_eq!(unidentified_result, json!({"participant": null}));
        }
        let credential_response = unidentified
            .get(&url)
            .header("authorization", "Bearer kubernetes-service-account-token")
            .header("impersonate-user", "system:serviceaccount:default:runner")
            .send()
            .await
            .unwrap();
        assert_eq!(credential_response.status(), StatusCode::OK);
        assert_eq!(
            serde_json::from_str::<Value>(&credential_response.text().await.unwrap()).unwrap(),
            json!({"participant": null})
        );

        for headers in [
            labels("alice", "robot"),
            labels("has space", "human"),
            {
                let mut headers = labels("alice", "human");
                headers.remove("x-ran-participant-kind");
                headers
            },
            {
                let mut headers = labels("alice", "human");
                headers.append("x-ran-participant-id", "alice".parse().unwrap());
                headers
            },
        ] {
            let response = unidentified
                .get(&url)
                .headers(headers)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let error: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
            assert!(error["error"].is_string());
        }
        // A rejected request must not affect the next request on the same client.
        assert_eq!(fetch(unidentified, url).await, json!({"participant": null}));
        server.abort();
    }
}
