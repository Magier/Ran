use std::collections::HashMap;

use armory::{Procedure, Ttp};
use ran_domain::OutputTransformKind;
use serde::{Deserialize, Serialize};

/// The backend ID for the built-in Ran C2.
pub const BUILTIN_C2_ID: &str = "c2/ran";

/// `fail_reason` emitted by a [`crate::ShellSession`] when its underlying stream
/// hits EOF. Session health is published independently by the shell's transport
/// monitor; this text describes the action failure only.
pub const SESSION_CLOSED_UNEXPECTEDLY: &str = "shell session closed unexpectedly";
pub const DEFAULT_EXECUTION_TIMEOUT_SECONDS: u64 = 150;

fn default_execution_timeout_seconds() -> u64 {
    DEFAULT_EXECUTION_TIMEOUT_SECONDS
}

/// Alias to the domain-owned output-transform enum.
pub type OutputTransform = OutputTransformKind;

/// Concrete runtime operation selected by Campaign after Armory templates have
/// been grounded. C2 dispatches on this enum and never infers control behavior
/// by parsing a shell command string.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ExecutionOperation {
    Shell {
        command: String,
    },
    LocalShell {
        command: String,
    },
    SelfSubjectRulesReview {
        namespace: String,
    },
    KubernetesExecSession {
        container: Option<String>,
    },
    KubernetesRequest {
        request: serde_json::Value,
    },
    AuthenticatedHttpRequest {
        request: serde_json::Value,
    },
    KubernetesCommand {
        command: String,
    },
    StartListener {
        port: u16,
        protocol: String,
    },
    StopListener {
        listener: String,
    },
    KillSession {
        session: String,
    },
    StartRanplantSession {
        command: String,
        listener_port: u16,
    },
    StartRedirector {
        play_id: String,
        remote_port: u16,
        listener: String,
    },
    StopRedirector {
        redirector: String,
    },
    Noop,
}

impl ExecutionOperation {
    pub fn command(&self) -> Option<&str> {
        match self {
            Self::Shell { command }
            | Self::LocalShell { command }
            | Self::KubernetesCommand { command }
            | Self::StartRanplantSession { command, .. } => Some(command),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecTtp {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub participant: Option<ran_domain::Participant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_environment: Option<ran_domain::ExecutionEnvironment>,
    /// Physical environment of an outer transport wrapper, when distinct from
    /// the environment that receives the payload command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport_environment: Option<ran_domain::ExecutionEnvironment>,
    pub id: String,
    pub ttp: Ttp,
    pub procedure: Procedure,
    pub operation: ExecutionOperation,
    pub args: HashMap<String, String>,
    /// The semantic target entity - the entity whose knowledge graph entry,
    /// system info, and execution records are updated by this command.
    /// Always the entity the operator is working with (e.g. a K8sNode after
    /// a container escape, or a ServiceAccount being exploited).
    pub target_id: String,
    /// Ordered execution chain: first element = what BuiltinC2 execs into,
    /// last element = where the command actually runs. Empty for purely
    /// local/C2-side commands.
    pub exec_chain: Vec<String>,
    pub exec_system_id: String,
    /// Authentication identity selected for Kubernetes API/kubectl operations.
    /// This is an entity ID only; credential material is never serialized here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_identity_id: Option<String>,
    /// Unix timestamp (milliseconds) when the command was dispatched.
    pub started_at_ms: u64,
    /// Maximum wall-clock time allowed after this command starts executing.
    /// Time spent queued behind another command on the same backend is excluded.
    #[serde(default = "default_execution_timeout_seconds")]
    pub execution_timeout_seconds: u64,
    /// Output post-processing required before parsers run.
    /// `None` means the raw output can be parsed directly.
    #[serde(default)]
    pub output_transform: Option<OutputTransform>,
    /// True when this command was generated as part of post-emulation cleanup
    /// rather than the primary attack sequence.
    #[serde(default)]
    pub is_cleanup: bool,
    /// Operator/agent rationale for running this command - why this step was
    /// chosen. Set from `ExecuteActionRequest.reasoning`; empty when none was
    /// supplied. Carried through to the audit record.
    #[serde(default)]
    pub reasoning: String,
}

impl ExecTtp {
    /// The entity BuiltinC2 directly execs into (first hop for routing).
    pub fn exec_entity(&self) -> &str {
        self.exec_chain.first().map(String::as_str).unwrap_or("")
    }
    /// The final entity where the command actually runs (for attribution).
    pub fn exec_target(&self) -> &str {
        self.exec_chain.last().map(String::as_str).unwrap_or("")
    }
}

/// Session probe data collected when a synchronous exec session is opened as
/// part of a TTP execution (e.g. `c2.kubectl_exec()`).
/// Embedded in `TtpExecuted` so the campaign can apply it after TTP effects,
/// avoiding the ordering problems of a separate `SessionConnected` event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionConnectedData {
    pub backend_id: String,
    pub target_entity_id: String,
    pub hostname: String,
    pub user: String,
    pub os: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    CancelledBeforeStart,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TtpExecuted {
    /// Discriminates lifecycle failures independently of the diagnostic text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_kind: Option<FailureKind>,
    pub id: String,
    pub success: bool,
    pub results: Vec<String>,
    pub exit_code: i32,
    pub fail_reason: String,
    /// Populated when a synchronous exec session was opened during TTP execution.
    /// The campaign processes this after applying TTP effects so the exec-channel
    /// edge created by those effects is available for session activation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_connected: Option<SessionConnectedData>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum C2Event {
    /// A bounded-time batch of output produced while a command is still
    /// running. `sequence` is monotonic per command. The final
    /// [`TtpExecuted`] remains the authoritative completion result.
    TtpOutput {
        cmd_id: String,
        sequence: u64,
        stdout: String,
        stderr: String,
        stdout_bytes: u64,
        stderr_bytes: u64,
    },
    TtpExecuted {
        cmd: Box<ExecTtp>,
        event: TtpExecuted,
        /// The action accomplished its primary effect, but a meaningful
        /// limitation remains. This is distinct from both a failed execution
        /// and an ordinary success.
        partial: bool,
    },
    /// A TCP listener was successfully bound on the given port.
    ///
    /// `cmd_id` is the execution that asked for it, so the campaign can attribute
    /// the resulting listener entity to that action rather than inventing an id
    /// no consumer can match.
    ListenerStarted {
        cmd_id: String,
        port: u16,
        protocol: String,
    },
    /// A listener's accept loop was torn down and its port released. Sessions
    /// that connected through it stay live - they are backends in their own
    /// right and do not depend on the listener that accepted them.
    ListenerStopped { cmd_id: String, port: u16 },
    /// A port-forward tunnel came up: `remote_port` on the playground now
    /// reaches the local listener on `listener_port`. `via` names the tool that
    /// built it, so the operator can tell one kind of redirector from another.
    ///
    /// Carries `cmd_id` for the same reason [`C2Event::ListenerStarted`] does:
    /// the redirector is the action's own product, and attributing it to the
    /// execution is what lets the timeline fold it into that action.
    RedirectorStarted {
        cmd_id: String,
        via: String,
        play_id: String,
        remote_port: u16,
        listener_port: u16,
    },
    /// A redirector's `labctl` process was killed and its remote port dropped.
    /// Both halves identify it - two playgrounds can forward the same port.
    RedirectorStopped {
        cmd_id: String,
        play_id: String,
        remote_port: u16,
    },
    /// A remote session connected, identified itself, and is now live.
    SessionConnected {
        backend_id: String,
        /// `node/{hostname}` - the entity this session exits into.
        target_entity_id: String,
        hostname: String,
        user: String,
        os: String,
        /// Target-side session implementation, such as `tcp` or `ranplant`.
        kind: String,
        port: Option<u16>,
    },
    /// A session backend lost its connection.
    SessionLost {
        backend_id: String,
        target_entity_id: String,
    },
    /// A session backend was explicitly closed by the operator. Unlike an
    /// unexpected loss, this removes its session channel from the campaign.
    SessionKilled { backend_id: String },
}
