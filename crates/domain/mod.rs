pub mod entities;
pub mod identity;
pub mod rbac;
pub mod relation;
pub mod relations;
pub mod types;

// Re-export the most commonly used types so callers can do
// `use ran_domain::{Pod, Namespace, ServiceAccount}` without long paths.
pub use entities::{
    format_listener, format_redirector, format_redirector_label, listener_port, split_redirector,
    AppService, C2Server, ConfigMap, CronJob, DaemonSet, Deployment, EndpointState, Entity,
    GCPBucket, GCPServiceAccount, GcpAccessToken, GraphEntity, Job, K8sCluster, K8sCredential,
    K8sCustomResource, K8sGateway, K8sGatewayListener, K8sHTTPBackend, K8sHTTPRoute, K8sIngress,
    K8sIngressPath, K8sIngressRule, K8sIngressTLS, K8sNode, K8sParentRef, K8sRole, K8sRoleBinding,
    K8sSecret, K8sService, K8sServicePort, Listener, Merge, Namespace, OperatorHost, Pod, PodPhase,
    PodSecurityAdmission, PssLevel, RbacSubject, Redirector, ReplicaSet, ServiceAccount,
    StatefulSet, SystemEntity, Transport, UnknownSystem, OPERATOR_HOST_ID,
};
pub use identity::{JwToken, ServiceAccountToken};
pub use rbac::{RbacPermission, RbacScopeKind, RbacScopeSource};
pub use relation::{C2Channel, Relation};
pub use relations::{
    AuthenticatesTo, BindsTo, CanReach, ContainerEscape, Contains, ForwardsTo, Grants,
    HostsListener, HostsService, KubeletExecSink, KubeletExecSource, ManagesNode, Owns, PodExec,
    RceCanExec, RelationSummary, RunsOn, SessionChannel, Uses,
};
pub use types::{
    AccessLevel, BinaryPresence, Confidence, Container, ContainerPort, EntityId,
    ExecutionEnvironment, K8sMeta, KnowledgeProvenance, Mount, NameConfidence, OutputTransformKind,
    OwnerRef, Process, SessionInfo, SessionStatus, SoftwareFact, SystemInfo,
};

/// Caller-supplied attribution, not an authenticated principal.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ParticipantKind {
    Human,
    Agent,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct Participant {
    pub id: String,
    pub kind: ParticipantKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}
