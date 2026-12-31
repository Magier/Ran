mod attack_flow_export;
pub mod config;

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use anyhow::Result;
use armory::Armory;
use axum::Router;
use c2::{C2Handle, C2Manager, C2RuntimeLimits, DEFAULT_MAX_CONCURRENT_EXECUTIONS};
use reqwest::Url;
use tokio::sync::broadcast;
use tracing::{error, info, warn};

use api::{ApiError, ApiService, GetRunningPodsParams, K8sResource, NamespaceUiConfig, UiConfig};
use campaign::{
    spawn_c2_event_processor_with_external_parser, Campaign, CampaignEvent, CampaignEventBus,
    EntitySummary, ExecuteActionError, ExecuteActionRequest, ExecuteActionResult,
    ExternalParseRequest, ExternalParseResponse, ExternalParser, InitialClusterKnowledge,
    InitialKnowledge, InitialKubeconfigKnowledge, KnowledgeProvenance,
};
use config::{NamespaceFilter, SeedKnowledgeConfig, TtpConfig};
use k8s::{
    kubeconfig_path_or_err, resolve_kubeconfig, Client, ResolvedKubeconfig,
    StaticKubeconfigCredential,
};
use ran_domain::{BinaryPresence, Entity, K8sCluster, K8sCredential, Pod, RelationSummary};

const C2_RUNTIME_LIMITS: C2RuntimeLimits = C2RuntimeLimits {
    command_queue_capacity: 256,
    event_buffer_capacity: 256,
    max_concurrent_executions: DEFAULT_MAX_CONCURRENT_EXECUTIONS,
};

fn namespace_ui_config(filter: &NamespaceFilter) -> NamespaceUiConfig {
    NamespaceUiConfig {
        excluded: filter.excluded.clone(),
        included: filter.included.clone(),
    }
}

// ---------------------------------------------------------------------------
// AppState - the ApiService implementation
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct AppState {
    participants: api::participant::Participants,
    viewers: api::viewers::ViewerPresence,
    sse_events: api::SseEventBus,
    /// Live Kubernetes client for the active kubeconfig context. `None` when
    /// startup could not authenticate (e.g. the current context uses an
    /// exec-auth plugin that failed to produce credentials). Cluster-facing
    /// operations must guard for this; local-only actions remain available so
    /// the operator can inspect what Ran was configured with.
    k8s: Option<Client>,
    campaign: Arc<RwLock<Campaign>>,
    c2: C2Handle,
    armory: Armory,
    namespace_filter: NamespaceFilter,
    /// Live scoring profile - mutable at runtime via the tuning API.
    scoring_profile: Arc<RwLock<utility_ai::Profile>>,
    /// Configured base profile (from ran.yaml), used by reset.
    scoring_base: utility_ai::Profile,
    /// Sidecar file persisting tuned overrides across restarts.
    scoring_sidecar: Option<PathBuf>,
    /// Feature flag enabling utility-AI recommendations and scoring.
    scoring_enabled: bool,
    /// Feature flag enabling the frontend tuning UI.
    scoring_tuning: bool,
    /// Live-captured operator decisions (pre-action candidate set + the chosen
    /// action) for calibration. Appended on every executed action.
    decision_log: Arc<RwLock<Vec<utility_ai::DecisionPoint>>>,
    /// Sidecar file (JSONL) persisting the decision log across restarts.
    decisions_sidecar: Option<PathBuf>,
    ran_name: String,
    initial_knowledge: InitialKnowledge,
    campaign_events: CampaignEventBus,
    plan_executors:
        Arc<Mutex<std::collections::HashMap<String, Arc<Mutex<planner::PlanExecutor>>>>>,
    /// Directory pre-defined plans are listed and loaded from by the web UI.
    plans_dir: PathBuf,
    /// Offline KubeTier metadata/full catalog.
    kubetier_catalog: Arc<kubetier::Catalog>,
    /// Serialize reset with action preparation and dispatch.
    campaign_operations: Arc<tokio::sync::RwLock<()>>,
}

impl AppState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        k8s: Option<Client>,
        campaign: Arc<RwLock<Campaign>>,
        c2: C2Handle,
        armory: Armory,
        namespace_filter: NamespaceFilter,
        scoring_profile: utility_ai::Profile,
        scoring_base: utility_ai::Profile,
        scoring_sidecar: Option<PathBuf>,
        scoring_enabled: bool,
        scoring_tuning: bool,
        ran_name: String,
        initial_knowledge: InitialKnowledge,
        campaign_events: CampaignEventBus,
        plans_dir: PathBuf,
        kubetier_catalog: kubetier::Catalog,
    ) -> Self {
        // The decision log lives next to the scoring sidecar so both share the
        // config's directory and lifecycle.
        let decisions_sidecar = scoring_sidecar
            .as_ref()
            .map(|p| p.with_extension("decisions.jsonl"));
        let decision_log = decisions_sidecar
            .as_ref()
            .map(|p| load_decision_log(p))
            .unwrap_or_default();
        Self {
            participants: Default::default(),
            viewers: Default::default(),
            sse_events: Default::default(),
            campaign_operations: Arc::new(tokio::sync::RwLock::new(())),
            k8s,
            campaign,
            c2,
            armory,
            namespace_filter,
            scoring_profile: Arc::new(RwLock::new(scoring_profile)),
            scoring_base,
            scoring_sidecar,
            scoring_enabled,
            scoring_tuning,
            decision_log: Arc::new(RwLock::new(decision_log)),
            decisions_sidecar,
            ran_name,
            initial_knowledge,
            campaign_events,
            plan_executors: Arc::new(Mutex::new(std::collections::HashMap::new())),
            plans_dir,
            kubetier_catalog: Arc::new(kubetier_catalog),
        }
    }

    pub fn with_viewer_presence(mut self, presence: api::viewers::ViewerPresence) -> Self {
        self.viewers = presence;
        self
    }

    pub fn with_participants(mut self, participants: api::participant::Participants) -> Self {
        self.participants = participants;
        self
    }

    /// Append a captured operator decision to the in-memory log and, if a sidecar
    /// is configured, the JSONL file. Best-effort: a persistence failure is logged,
    /// never fatal to the action being executed.
    fn record_decision(&self, dp: utility_ai::DecisionPoint) {
        if let Some(path) = &self.decisions_sidecar {
            match serde_json::to_string(&dp) {
                Ok(line) => {
                    use std::io::Write;
                    match std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                    {
                        Ok(mut f) => {
                            if let Err(e) = writeln!(f, "{line}") {
                                warn!(path = %path.display(), error = %e, "failed to append decision log");
                            }
                        }
                        Err(e) => {
                            warn!(path = %path.display(), error = %e, "failed to open decision log")
                        }
                    }
                }
                Err(e) => warn!(error = %e, "failed to serialize captured decision"),
            }
        }
        if let Ok(mut log) = self.decision_log.write() {
            log.push(dp);
        }
    }

    /// Fit a scoring profile from the operator decisions captured so far, so the
    /// utility AI reproduces those choices under the same conditions. Returns
    /// `None` if nothing has been captured yet.
    pub fn calibrate(&self) -> Option<utility_ai::Calibration> {
        let log = self.decision_log.read().ok()?;
        if log.is_empty() {
            return None;
        }
        let names = utility_ai::utility_consideration_names();
        let calibration = utility_ai::fit(&names, &log, &utility_ai::FitOptions::default());

        // `fit` drops decisions whose feature width doesn't match the current
        // consideration set (a log spanning a considerations change). If none
        // remain, there's nothing meaningful to calibrate from.
        let used = calibration.per_decision.len();
        if used == 0 {
            warn!(
                captured = log.len(),
                "no captured decisions match the current consideration set (stale decision log); nothing to calibrate"
            );
            return None;
        }
        if used < log.len() {
            warn!(
                used,
                captured = log.len(),
                "calibrating on decisions matching the current consideration set; older/mismatched entries dropped"
            );
        }
        Some(calibration)
    }

    /// Build, dispatch, and await cleanup actions for everything executed so far
    /// (TTPs that declare a `cleanup` procedure - e.g. deleting created pods).
    /// Shared by `reset_campaign` and the launch-time plan runner. Waits up to
    /// 30s for the cleanup results to be recorded, then returns.
    pub(crate) async fn run_cleanup(&self) -> Result<(), ApiError> {
        let (cleanup_actions, mut failures) = {
            let mut campaign = self
                .campaign
                .write()
                .map_err(|_| ApiError::internal("campaign lock poisoned"))?;
            campaign.build_cleanup_actions_with_failures(&self.armory)
            // write lock released here
        };

        if cleanup_actions.is_empty() && failures.is_empty() {
            info!("no cleanup actions to run");
            return Ok(());
        }

        let cleanup_ids: std::collections::HashSet<String> =
            cleanup_actions.iter().map(|e| e.id.clone()).collect();

        info!(count = cleanup_ids.len(), "dispatching cleanup actions");

        // Cleanup ExecTtps are intentionally not registered in open_steps -
        // we track completion by polling execution_records instead.
        let mut pending = cleanup_ids;
        let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(30);
        for exec in cleanup_actions {
            let id = exec.id.clone();
            let result = tokio::time::timeout_at(deadline, self.c2.send(exec))
                .await
                .map_err(|_| "dispatch timed out".to_string())
                .and_then(|result| result);
            if let Err(error) = result {
                pending.remove(&id);
                failures.push(format!("{id}: cleanup dispatch failed: {error}"));
            }
        }

        // Wait for all cleanup results to be recorded by the C2 event processor.
        // Poll with 200 ms intervals, sharing the dispatch deadline.
        loop {
            let completed = {
                let guard = self
                    .campaign
                    .read()
                    .map_err(|_| ApiError::internal("campaign lock poisoned"))?;
                guard
                    .get_execution_records()
                    .iter()
                    .filter(|r| r.is_cleanup && pending.contains(&r.id))
                    .map(|r| (r.id.clone(), r.success && !r.partial, r.fail_reason.clone()))
                    .collect::<Vec<_>>()
            };
            for (id, success, reason) in completed {
                pending.remove(&id);
                if !success {
                    failures.push(format!("{id}: cleanup failed or incomplete: {reason}"));
                }
            }
            if pending.is_empty() {
                info!("cleanup results collected");
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                let mut ids: Vec<_> = pending.into_iter().collect();
                ids.sort();
                failures.push(format!("cleanup timed out after 30s: {}", ids.join(", ")));
                break;
            }
            tokio::time::sleep(tokio::time::Duration::from_millis(200)).await;
        }

        if failures.is_empty() {
            Ok(())
        } else {
            Err(ApiError::internal(format!(
                "cleanup incomplete: {}",
                failures.join("; ")
            )))
        }
    }

    async fn register_captured_k8s_client(
        &self,
        cmd: &ExecuteActionRequest,
    ) -> Result<(), ExecuteActionError> {
        let Some(ttp) = self.armory.get_ttp(&cmd.action_id) else {
            return Ok(());
        };
        if !campaign::ttp_applicability::ttp_uses_k8s_auth(ttp) {
            return Ok(());
        }

        let identity_id = cmd
            .auth_identity_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .unwrap_or(&cmd.target_id);
        if self.c2.has_k8s_client(identity_id).await {
            return Ok(());
        }
        let credential = {
            let campaign = self.campaign.read().map_err(|_| {
                ExecuteActionError::InvariantViolation("campaign lock poisoned".to_string())
            })?;
            campaign
                .get_entities()
                .into_iter()
                .find_map(|entity| match entity {
                    campaign::CampaignEntityRef::K8sCredential(credential)
                        if credential.entity_id().0 == identity_id
                            && campaign::ttp_applicability::credential_has_replayable_auth(
                                credential,
                            ) =>
                    {
                        Some(credential.clone())
                    }
                    _ => None,
                })
        };
        let Some(credential) = credential else {
            return Ok(());
        };

        let client = Client::from_static_credential(StaticKubeconfigCredential {
            context_name: credential.context_name,
            endpoint: credential.endpoint,
            tls_server_name: credential.tls_server_name,
            ca_data: credential.ca_data,
            token: credential.token,
            cert_data: credential.cert_data,
            key_data: credential.key_data,
        })
        .await
        .map_err(|error| {
            ExecuteActionError::InvalidInput(format!(
                "cannot use captured kubeconfig credential '{identity_id}': {error:#}"
            ))
        })?;
        self.c2
            .register_k8s_client(identity_id.to_string(), client)
            .await;
        Ok(())
    }
}

/// Lightweight summary of a plan file on disk, listed by the web UI so the
/// operator can pick one to load without downloading the full YAML.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PlanSummary {
    /// File name within the plans directory (what `load_plan` expects).
    pub filename: String,
    /// Plan `id` from the YAML.
    pub id: String,
    /// Human-readable plan name.
    pub name: String,
    /// Optional plan description.
    pub description: Option<String>,
    /// Number of steps in the plan.
    pub steps: usize,
}

#[async_trait::async_trait]
impl ApiService for AppState {
    fn sse_events(&self) -> &api::SseEventBus {
        &self.sse_events
    }

    fn viewer_presence(&self) -> api::viewers::ViewerPresence {
        self.viewers.clone()
    }
    fn participant_store(&self) -> api::participant::Participants {
        self.participants.clone()
    }

    fn ui_config(&self) -> UiConfig {
        UiConfig {
            namespaces: namespace_ui_config(&self.namespace_filter),
        }
    }

    async fn get_running_pods(
        &self,
        params: GetRunningPodsParams,
    ) -> Result<Vec<K8sResource>, ApiError> {
        // A --namespace flag on the CLI scopes the listing to one namespace and
        // bypasses the config filter (it acts as an implicit whitelist of one).
        // Treat an empty string the same as absent - don't bypass the filter.
        let scope_ns = params.namespace.as_deref().filter(|ns| !ns.is_empty());

        let Some(k8s) = self.k8s.as_ref() else {
            return Err(ApiError::internal(
                "no active Kubernetes client - pod discovery unavailable until a working kubeconfig is loaded",
            ));
        };
        let pods = k8s
            .get_running_pods(scope_ns)
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;

        Ok(pods
            .into_iter()
            .filter(|p| {
                // When scoped to a single namespace the filter is already applied
                // by the k8s call above; skip filtering to avoid double-checking.
                if scope_ns.is_some() {
                    return true;
                }
                match p.namespace.as_deref() {
                    Some(ns) => self.namespace_filter.should_include(ns),
                    None => true,
                }
            })
            .map(|p| K8sResource {
                id: p.id,
                name: p.name,
                namespace: p.namespace,
                kind: "pod".to_string(),
                phase: p.phase,
                ready: p.ready,
                state_reason: p.state_reason,
            })
            .collect())
    }

    fn set_entity_display_name(&self, entity_id: &str, display_name: &str) -> Result<(), ApiError> {
        use campaign::DisplayNameError;
        let mut campaign = self
            .campaign
            .write()
            .map_err(|_| ApiError::internal("campaign lock poisoned"))?;
        let (entity_id, display_name) = campaign
            .set_entity_display_name(entity_id, display_name)
            .map_err(|e| match e {
            DisplayNameError::BlankEntityId => ApiError::bad_request("entityId must not be blank"),
            DisplayNameError::ControlCharacter => {
                ApiError::bad_request("displayName cannot contain control characters")
            }
            DisplayNameError::InvalidLength => {
                ApiError::bad_request("displayName must contain 1 to 128 characters")
            }
            DisplayNameError::UnknownEntity => ApiError::not_found("unknown entityId"),
        })?;
        let _ = self
            .campaign_events
            .publish(CampaignEvent::EntityDisplayNameChanged {
                entity_id,
                display_name,
            });
        Ok(())
    }

    fn with_campaign<T>(&self, read: impl FnOnce(&Campaign) -> T) -> Result<T, ApiError> {
        let campaign = self
            .campaign
            .read()
            .map_err(|_| ApiError::internal("campaign lock poisoned"))?;
        Ok(read(&campaign))
    }

    fn scoring_profile(&self) -> utility_ai::Profile {
        self.scoring_profile
            .read()
            .map(|p| p.clone())
            .unwrap_or_default()
    }

    fn set_scoring_profile(&self, profile: utility_ai::Profile) {
        if let Ok(mut guard) = self.scoring_profile.write() {
            *guard = profile;
        }
    }

    fn save_scoring_profile(&self) -> Result<(), String> {
        let path = self
            .scoring_sidecar
            .as_ref()
            .ok_or_else(|| "no scoring sidecar path configured".to_string())?;
        let profile = self
            .scoring_profile
            .read()
            .map_err(|_| "scoring profile lock poisoned".to_string())?
            .clone();
        let yaml = serde_yaml::to_string(&profile).map_err(|e| e.to_string())?;
        std::fs::write(path, yaml).map_err(|e| format!("failed to write {}: {e}", path.display()))
    }

    fn reset_scoring_profile(&self) -> utility_ai::Profile {
        let base = self.scoring_base.clone();
        if let Ok(mut guard) = self.scoring_profile.write() {
            *guard = base.clone();
        }
        // Drop persisted overrides so the reset survives a restart too.
        if let Some(path) = &self.scoring_sidecar {
            let _ = std::fs::remove_file(path);
        }
        base
    }

    fn scoring_tuning_enabled(&self) -> bool {
        self.scoring_enabled && self.scoring_tuning
    }

    fn scoring_enabled(&self) -> bool {
        self.scoring_enabled
    }

    fn kubetier_catalog(&self) -> kubetier::Catalog {
        (*self.kubetier_catalog).clone()
    }

    fn calibrate_scoring(&self) -> Option<utility_ai::Calibration> {
        self.calibrate()
    }

    async fn reset_campaign(&self) -> Result<(), ApiError> {
        let _operations = self.campaign_operations.write().await;
        let quiesce_result = self.c2.quiesce().await;
        let quiesce_failure = match quiesce_result {
            Ok(report) => {
                let mut campaign = self
                    .campaign
                    .write()
                    .map_err(|_| ApiError::internal("campaign lock poisoned"))?;
                for id in report.unstarted {
                    campaign.skip_cleanup_for_unstarted(&id);
                }
                if report.interrupted.is_empty() {
                    None
                } else {
                    Some(format!(
                        "actions interrupted during reset: {}",
                        report.interrupted.join(", ")
                    ))
                }
            }
            Err(error) => Some(error),
        };
        // Keep diagnostics on failure, but always attempt transport teardown.
        let cleanup_result = self.run_cleanup().await;
        let _events = self.c2.campaign_event_gate().write_owned().await;
        let teardown_result = self.c2.reset().await;
        match (cleanup_result, teardown_result, quiesce_failure) {
            (Ok(()), Ok(()), None) => {}
            (cleanup, teardown, quiesce) => {
                let mut failures = Vec::new();
                if let Some(error) = quiesce {
                    failures.push(error);
                }
                if let Err(error) = cleanup {
                    failures.push(error.body.error);
                }
                if let Err(error) = teardown {
                    failures.push(format!("C2 teardown incomplete: {error}"));
                }
                return Err(ApiError::internal(format!(
                    "campaign reset incomplete; campaign retained: {}",
                    failures.join("; ")
                )));
            }
        }

        // -----------------------------------------------------------------------
        // Phase 2: wipe campaign state
        // -----------------------------------------------------------------------
        let mut campaign = self
            .campaign
            .write()
            .map_err(|_| ApiError::internal("campaign lock poisoned"))?;
        campaign.reset_with_knowledge(self.ran_name.clone(), self.initial_knowledge.clone());
        let _ = self.campaign_events.publish(CampaignEvent::Reset);
        Ok(())
    }

    async fn get_armory(&self, params: api::GetArmoryParams) -> Result<Vec<armory::Ttp>, ApiError> {
        Ok(self.armory.ttps_for_tactic(params.tactic.as_deref()))
    }

    async fn execute_action(
        &self,
        cmd: ExecuteActionRequest,
    ) -> Result<ExecuteActionResult, ApiError> {
        let permit = self.c2.reserve().await.map_err(ApiError::internal)?;
        // Never hold reserved capacity while waiting for reset: its cleanup
        // commands need that capacity too. Requests racing reset can retry.
        let _operations = self.campaign_operations.try_read().map_err(|_| {
            ApiError::internal("campaign reset in progress; retry the action after reset")
        })?;
        if !permit.is_current() {
            return Err(ApiError::internal(
                "campaign changed while waiting to dispatch action",
            ));
        }
        if let Err(error) = self.stage_live_initial_access_target(&cmd).await {
            return Err(self.record_preparation_error(&cmd, error));
        }

        if let Err(error) = self.register_captured_k8s_client(&cmd).await {
            return Err(self.record_preparation_error(&cmd, error));
        }

        let action_id = cmd.action_id.clone();
        let target_id = cmd.target_id.clone();
        let exec_system_id = cmd.exec_system_id.clone().unwrap_or_default();
        let procedure_id = cmd.procedure_id.clone().unwrap_or_default();
        let arg_keys = cmd.args.keys().cloned().collect::<Vec<_>>();

        info!(
            action_id = %action_id,
            target_id = %target_id,
            exec_system_id = %exec_system_id,
            procedure_id = %procedure_id,
            arg_keys = ?arg_keys,
            "Executing action"
        );

        let request_ctx = cmd.clone();

        let exec = {
            let mut campaign = self.campaign.write().map_err(|_| {
                error!("campaign lock poisoned while executing action");
                ApiError::internal("campaign lock poisoned")
            })?;

            let exec = match campaign.prepare_action(cmd, &self.armory) {
                Ok(exec) => exec,
                Err(err) => {
                    drop(campaign);
                    return Err(self.record_preparation_error(&request_ctx, err));
                }
            };
            // Capture the decision under the operator's *actual* pre-action
            // conditions (zero reconstruction) for calibration. `prepare_action`
            // only grounded the command - no effects applied yet - so this is the
            // exact state the choice was made in.
            let captured = self
                .scoring_enabled
                .then(|| {
                    utility_ai::decision_point(
                        &campaign,
                        self.armory.ttps(),
                        &exec.ttp.id,
                        &exec.target_id,
                    )
                })
                .flatten();
            campaign.add_open_step(exec.clone());
            (exec, captured)
        };
        let (exec, captured) = exec;
        if let Some(dp) = captured {
            self.record_decision(dp);
        }

        publish_ttp_dispatched(&self.sse_events, &exec);

        permit.send(exec.clone()).map_err(|message| {
            error!("failed to enqueue exec_ttp command: {}", message);
            ApiError::internal(message)
        })?;

        info!(
            cmd_id = %exec.id,
            action_id = %exec.ttp.id,
            target_id = %exec.target_id,
            "execute_action queued"
        );

        Ok(ExecuteActionResult {
            cmd_id: exec.id.clone(),
            event: campaign::ExecutedActionEvent {
                participant: exec.participant.clone(),
                id: exec.id.clone(),
                cmd_id: exec.id,
                ttp: exec.ttp,
                args: exec.args,
                exec_system_id: exec.exec_system_id,
                success: true,
                fail_reason: String::new(),
            },
        })
    }

    async fn execute_plan(
        &self,
        plan_yaml: String,
        participant: Option<ran_domain::Participant>,
    ) -> Result<String, ApiError> {
        let plan: planner::PlanDefinition =
            serde_yaml::from_str(&plan_yaml).map_err(|e| ApiError::bad_request(e.to_string()))?;
        let plan_id = plan.id.clone();
        let executor =
            planner::PlanExecutor::new(plan).map_err(|e| ApiError::bad_request(e.to_string()))?;
        let executor = Arc::new(Mutex::new(executor));

        self.plan_executors
            .lock()
            .unwrap()
            .insert(plan_id.clone(), executor.clone());

        let this = self.clone();
        let plan_id_bg = plan_id.clone();
        tokio::spawn(async move {
            // How long to wait for a step outcome before treating the plan as
            // stalled (no in-flight work, yet steps remain that can't resolve).
            const PLAN_STALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
            let mut events = this.campaign_events.subscribe();

            loop {
                // Run tick
                let dispatches = {
                    let campaign = this.campaign.read().unwrap();
                    executor.lock().unwrap().tick(&campaign)
                };

                for mut dispatch in dispatches {
                    dispatch.request.participant = participant.clone();
                    let step_id = dispatch.step_id.clone();
                    let action_id = dispatch.request.action_id.clone();
                    let target_id = dispatch.request.target_id.clone();
                    match this.execute_action(dispatch.request).await {
                        Ok(result) => {
                            info!(
                                plan_id = %plan_id_bg,
                                step_id = %step_id,
                                action_id = %action_id,
                                target_id = %target_id,
                                cmd_id = %result.cmd_id,
                                "plan step dispatched"
                            );
                            executor
                                .lock()
                                .unwrap()
                                .record_dispatched(&step_id, vec![result.cmd_id.clone()]);
                            let _ =
                                this.campaign_events
                                    .publish(CampaignEvent::PlanStepDispatched {
                                        plan_id: plan_id_bg.clone(),
                                        step_id,
                                        exec_count: 1,
                                    });
                        }
                        Err(e) => {
                            tracing::error!(
                                "plan dispatch error for step {}: {}",
                                step_id,
                                e.body.error
                            );
                        }
                    }
                }

                if executor.lock().unwrap().is_complete() {
                    break;
                }

                // Wait for the next TtpExecuted event, with a stall deadline so a
                // plan whose remaining steps can never resolve (missing target,
                // unmet graph predicate) terminates instead of hanging forever.
                // Also watch for Ctrl-C: axum's graceful shutdown waits for SSE
                // connections to drain, so the runtime may not drop this task
                // promptly - we need to observe the signal ourselves.
                let next = loop {
                    tokio::select! {
                        _ = tokio::signal::ctrl_c() => {
                            tracing::info!(plan_id = %plan_id_bg, "plan runner stopping on shutdown signal");
                            return;
                        }
                        result = tokio::time::timeout(PLAN_STALL_TIMEOUT, events.recv()) => {
                            match result {
                                Ok(Ok(CampaignEvent::TtpExecuted {
                                    cmd_id, success, ..
                                })) => break Some((cmd_id, success)),
                                Ok(Ok(_)) => continue,
                                Ok(Err(_)) => return, // event channel closed
                                Err(_) => break None, // timed out
                            }
                        }
                    }
                };

                let plan_events = match next {
                    Some((cmd_id, success)) => {
                        let (effective_success, expect_reason) = {
                            let expect = executor.lock().unwrap().expectation_for_cmd(&cmd_id);
                            if let Some(expect) = expect {
                                if expect.min_facts_written > 0 {
                                    let facts_written: usize = this
                                        .campaign
                                        .read()
                                        .map(|c| {
                                            c.get_parse_audits()
                                                .iter()
                                                .filter(|a| a.cmd_id == cmd_id)
                                                .filter(|a| {
                                                    matches!(
                                                        a.parse_result,
                                                        campaign::ParseResult::Parsed
                                                    )
                                                })
                                                .map(|a| a.inferred_facts_written)
                                                .sum()
                                        })
                                        .unwrap_or(0);
                                    if facts_written < expect.min_facts_written {
                                        let reason = format!(
                                            "expectation unmet: inferred_facts_written={} < required {}",
                                            facts_written, expect.min_facts_written
                                        );
                                        (false, Some(reason))
                                    } else {
                                        (success, None)
                                    }
                                } else {
                                    (success, None)
                                }
                            } else {
                                (success, None)
                            }
                        };

                        if let Some(reason) = expect_reason {
                            tracing::warn!(plan_id = %plan_id_bg, cmd_id = %cmd_id, %reason, "plan step expectation failed");
                        }

                        let armory = this.armory.clone();
                        executor.lock().unwrap().on_ttp_executed(
                            &cmd_id,
                            effective_success,
                            None,
                            &armory,
                        )
                    }
                    None => {
                        // An action may genuinely still be running - keep waiting.
                        // Otherwise the plan is stalled: drive the unresolvable
                        // steps terminal so it can complete.
                        if executor.lock().unwrap().has_in_flight() {
                            continue;
                        }
                        tracing::warn!(
                            plan_id = %plan_id_bg,
                            "plan stalled with no in-flight actions; failing unresolvable steps"
                        );
                        let campaign = this.campaign.read().unwrap();
                        executor.lock().unwrap().fail_stalled(&campaign)
                    }
                };

                for event in &plan_events {
                    use planner::PlanEvent;
                    match event {
                        PlanEvent::StepCompleted { step_id, success } => {
                            info!(
                                plan_id = %plan_id_bg,
                                step_id = %step_id,
                                success = *success,
                                "plan step completed"
                            );
                        }
                        PlanEvent::StepSkipped { step_id, reason } => {
                            info!(
                                plan_id = %plan_id_bg,
                                step_id = %step_id,
                                reason = %reason,
                                "plan step skipped"
                            );
                        }
                        PlanEvent::StepFailed { step_id, reason } => {
                            warn!(
                                plan_id = %plan_id_bg,
                                step_id = %step_id,
                                reason = %reason,
                                "plan step failed"
                            );
                        }
                        PlanEvent::PlanComplete => {
                            info!(plan_id = %plan_id_bg, "plan complete");
                        }
                        _ => {}
                    }

                    let campaign_event = match event {
                        PlanEvent::StepCompleted { step_id, success } => {
                            Some(CampaignEvent::PlanStepCompleted {
                                plan_id: plan_id_bg.clone(),
                                step_id: step_id.clone(),
                                success: *success,
                            })
                        }
                        PlanEvent::StepSkipped { step_id, reason } => {
                            Some(CampaignEvent::PlanStepSkipped {
                                plan_id: plan_id_bg.clone(),
                                step_id: step_id.clone(),
                                reason: reason.clone(),
                            })
                        }
                        PlanEvent::StepFailed { step_id, reason } => {
                            Some(CampaignEvent::PlanStepFailed {
                                plan_id: plan_id_bg.clone(),
                                step_id: step_id.clone(),
                                reason: reason.clone(),
                            })
                        }
                        PlanEvent::PlanComplete => Some(CampaignEvent::PlanComplete {
                            plan_id: plan_id_bg.clone(),
                        }),
                        _ => None,
                    };
                    if let Some(e) = campaign_event {
                        let _ = this.campaign_events.publish(e);
                    }
                }

                if executor.lock().unwrap().is_complete() {
                    break;
                }
            }
        });

        Ok(plan_id)
    }

    async fn get_plan_status(&self, plan_id: &str) -> Result<serde_json::Value, ApiError> {
        let executors = self.plan_executors.lock().unwrap();
        let executor = executors
            .get(plan_id)
            .ok_or_else(|| ApiError::not_found(format!("plan '{}' not found", plan_id)))?;
        let executor = executor.lock().unwrap();
        Ok(serde_json::json!({
            "plan_id": plan_id,
            "is_complete": executor.is_complete(),
        }))
    }

    async fn export_attack_flow(
        &self,
        profile: api::AttackFlowProfile,
    ) -> Result<Option<serde_json::Value>, ApiError> {
        let observations = {
            let campaign = self
                .campaign
                .read()
                .map_err(|_| ApiError::internal("campaign lock poisoned"))?;
            attack_flow_export::project(&campaign, &self.armory, profile)
        };
        Ok(attack_flow::bundle(&observations))
    }

    async fn export_plan(
        &self,
        include_failed: bool,
        name: Option<String>,
        description: Option<String>,
    ) -> Result<String, ApiError> {
        let campaign = self
            .campaign
            .read()
            .map_err(|_| ApiError::internal("campaign lock poisoned"))?;
        let opts = planner::ExportOptions { include_failed };
        let mut plan = planner::export_plan(campaign.get_execution_records(), &opts, &self.armory);
        if let Some(name) = name
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
        {
            plan.name = name;
        }
        if let Some(description) = description.map(|value| value.trim().to_string()) {
            plan.description = (!description.is_empty()).then_some(description);
        }
        let yaml = serde_yaml::to_string(&plan).map_err(|e| ApiError::internal(e.to_string()))?;
        Ok(yaml)
    }

    async fn list_plans(&self) -> Result<Vec<serde_json::Value>, ApiError> {
        // Recursively collect candidate YAML files. A missing plans directory is
        // not an error - just an empty list.
        let mut files = Vec::new();
        match collect_yaml_files(&self.plans_dir, &mut files) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => {
                return Err(ApiError::internal(format!(
                    "failed to read plans directory {}: {}",
                    self.plans_dir.display(),
                    e
                )))
            }
        }

        let mut summaries = Vec::new();
        for path in files {
            // `filename` is the path relative to the plans directory, using `/`
            // separators, so nested plans round-trip through `load_plan`.
            let Some(filename) = path
                .strip_prefix(&self.plans_dir)
                .ok()
                .and_then(|rel| rel.to_str())
                .map(|s| s.replace('\\', "/"))
            else {
                continue;
            };

            // Best-effort: skip files that don't parse as a plan.
            let text = match std::fs::read_to_string(&path) {
                Ok(t) => t,
                Err(e) => {
                    warn!(path = %path.display(), error = %e, "failed to read plan file; skipping");
                    continue;
                }
            };
            let plan = match serde_yaml::from_str::<planner::PlanDefinition>(&text) {
                Ok(p) => p,
                Err(e) => {
                    warn!(path = %path.display(), error = %e, "not a valid plan; skipping");
                    continue;
                }
            };

            let summary = PlanSummary {
                filename,
                id: plan.id,
                name: plan.name,
                description: plan.description,
                steps: plan.steps.len(),
            };
            match serde_json::to_value(summary) {
                Ok(v) => summaries.push(v),
                Err(e) => warn!(error = %e, "failed to serialize plan summary; skipping"),
            }
        }

        // Stable order so the UI list doesn't shuffle between requests.
        summaries.sort_by(|a, b| {
            a.get("filename")
                .and_then(|v| v.as_str())
                .cmp(&b.get("filename").and_then(|v| v.as_str()))
        });
        Ok(summaries)
    }

    async fn load_plan(
        &self,
        filename: String,
        participant: Option<ran_domain::Participant>,
    ) -> Result<String, ApiError> {
        let path = resolve_plan_path(&self.plans_dir, &filename)?;
        let yaml = match std::fs::read_to_string(&path) {
            Ok(y) => y,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(ApiError::not_found(format!("plan '{filename}' not found")))
            }
            Err(e) => {
                return Err(ApiError::internal(format!(
                    "failed to read plan {}: {}",
                    path.display(),
                    e
                )))
            }
        };

        // Seed root-step targets from the live cluster (same as the CLI launch
        // path) so plans loaded from the UI behave identically.
        if let Ok(plan) = serde_yaml::from_str::<planner::PlanDefinition>(&yaml) {
            seed_initial_access_targets(self, &plan).await;
        }

        self.execute_plan(yaml, participant).await
    }
}

// ---------------------------------------------------------------------------
// ScriptParserRunner - external parser backed by executable scripts
// ---------------------------------------------------------------------------

/// Looks for scripts in `{parsers_dir}/{effect_name}.{ext}` and executes them
/// with JSON context on stdin.  Scripts must print a JSON response to stdout.
///
/// Supported extensions, tried in order: `.py`, `.sh`.
pub struct ScriptParserRunner {
    parsers_dir: PathBuf,
    generator_webhook: Option<Url>,
    webhook_explicit: bool,
    webhook_client: reqwest::Client,
}

impl ScriptParserRunner {
    pub fn new(parsers_dir: PathBuf) -> Self {
        let configured_webhook = std::env::var("RAN_PARSER_GENERATOR_WEBHOOK").ok();
        let webhook_explicit = configured_webhook.is_some();

        let generator_webhook = configured_webhook
            .as_deref()
            .and_then(|raw| {
                if matches!(raw, "off" | "none" | "disabled") {
                    return None;
                }

                match Url::parse(raw) {
                    Ok(url) if is_loopback_url(&url) => Some(url),
                    Ok(url) => {
                        warn!(
                            webhook = %url,
                            "Ignoring parser-gap webhook because only localhost/loopback endpoints are allowed"
                        );
                        None
                    }
                    Err(e) => {
                        warn!(error = %e, value = %raw, "Invalid RAN_PARSER_GENERATOR_WEBHOOK URL");
                        None
                    }
                }
            });

        if let Some(url) = &generator_webhook {
            info!(webhook = %url, "parser-gap generator webhook enabled");
        }

        ensure_crypto_provider();
        let webhook_client = reqwest::Client::builder()
            .timeout(Duration::from_millis(1500))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            parsers_dir,
            generator_webhook,
            webhook_explicit,
            webhook_client,
        }
    }

    /// Find the first matching script for the given effect id.
    fn find_script(&self, effect_id: &str) -> Option<PathBuf> {
        let name = armory::canonical_parser_stem(effect_id)?;

        for ext in &["py", "sh"] {
            let candidate = self.parsers_dir.join(format!("{}.{}", name, ext));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    async fn run_script(
        &self,
        script_path: &PathBuf,
        request: &ExternalParseRequest,
    ) -> Option<ExternalParseResponse> {
        let input_json = match serde_json::to_string(request) {
            Ok(j) => j,
            Err(e) => {
                warn!(error = %e, "failed to serialise external parse request");
                return None;
            }
        };

        let interpreter = match script_path.extension().and_then(|e| e.to_str()) {
            Some("py") => "python3",
            Some("sh") => "sh",
            _ => return None,
        };

        info!(
            effect_id = %request.effect_id,
            script = %script_path.display(),
            "invoking external script parser"
        );

        let result = tokio::process::Command::new(interpreter)
            .arg(script_path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn();

        let mut child = match result {
            Ok(c) => c,
            Err(e) => {
                warn!(
                    script = %script_path.display(),
                    error = %e,
                    "failed to spawn external parser script"
                );
                return None;
            }
        };

        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt;
            if let Err(e) = stdin.write_all(input_json.as_bytes()).await {
                warn!(error = %e, "failed to write to script stdin");
                return None;
            }
            drop(stdin);
        }

        let output = match child.wait_with_output().await {
            Ok(o) => o,
            Err(e) => {
                warn!(error = %e, "external parser script failed");
                return None;
            }
        };

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            warn!(
                exit_code = output.status.code().unwrap_or(-1),
                stderr = %stderr,
                "external parser script exited with error"
            );
            return None;
        }

        match serde_json::from_slice::<ExternalParseResponse>(&output.stdout) {
            Ok(response) => Some(response),
            Err(e) => {
                let stdout_preview =
                    String::from_utf8_lossy(&output.stdout[..output.stdout.len().min(512)]);
                warn!(
                    error = %e,
                    stdout_preview = %stdout_preview,
                    "external parser script produced invalid JSON"
                );
                None
            }
        }
    }

    async fn notify_generator(
        &self,
        request: &ExternalParseRequest,
    ) -> Option<ExternalParseResponse> {
        let Some(url) = &self.generator_webhook else {
            return None;
        };

        let response = match self
            .webhook_client
            .post(url.clone())
            .json(request)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                if self.webhook_explicit {
                    warn!(
                        webhook = %url,
                        error = %e,
                        "parser-gap webhook unavailable; continuing without generator"
                    );
                }
                return None;
            }
        };

        if !response.status().is_success() {
            if self.webhook_explicit {
                warn!(
                    webhook = %url,
                    status = %response.status(),
                    "parser-gap webhook returned non-success"
                );
            }
            return None;
        }

        let body: serde_json::Value = match response.json().await {
            Ok(v) => v,
            Err(_) => {
                // Empty/non-JSON body is valid for "generated parser written".
                return None;
            }
        };

        if body.get("system").is_some() {
            match serde_json::from_value::<ExternalParseResponse>(body.clone()) {
                Ok(parsed) => return Some(parsed),
                Err(e) => {
                    warn!(error = %e, "webhook returned invalid ExternalParseResponse JSON");
                }
            }
        }

        if let Some(parse_value) = body.get("parse") {
            match serde_json::from_value::<ExternalParseResponse>(parse_value.clone()) {
                Ok(parsed) => return Some(parsed),
                Err(e) => {
                    warn!(error = %e, "webhook 'parse' field has invalid shape");
                }
            }
        }

        None
    }
}

#[async_trait::async_trait]
impl ExternalParser for ScriptParserRunner {
    async fn try_parse(&self, request: ExternalParseRequest) -> Option<ExternalParseResponse> {
        if let Some(script_path) = self.find_script(&request.effect_id) {
            if let Some(parsed) = self.run_script(&script_path, &request).await {
                return Some(parsed);
            }
        }

        // Give an optional external generator process a chance to react to the
        // parser gap. It can either return parsed facts directly, or create a
        // script on disk that we'll discover in the retry below.
        if let Some(parsed) = self.notify_generator(&request).await {
            return Some(parsed);
        }

        // Retry once in case the webhook generated a new script.
        if let Some(script_path) = self.find_script(&request.effect_id) {
            return self.run_script(&script_path, &request).await;
        }

        None
    }
}

fn is_loopback_url(url: &Url) -> bool {
    matches!(
        url.host_str(),
        Some("localhost") | Some("127.0.0.1") | Some("::1")
    )
}

fn credential_from_resolved(
    resolved: &ResolvedKubeconfig,
    name: impl Into<String>,
) -> K8sCredential {
    let mut credential =
        K8sCredential::new(resolved.server.clone().unwrap_or_default()).with_name(name);
    credential.context_name = Some(resolved.context_name.clone());
    credential.source_path = resolved
        .source_path()
        .map(|path| path.display().to_string());
    credential.default_namespace = resolved.default_namespace.clone();
    credential.user_name = resolved.user_name.clone();
    credential.auth_method = resolved.auth_method.clone();
    credential.has_token = resolved.has_token;
    credential.has_client_certificate = resolved.has_client_certificate;
    credential.has_client_key = resolved.has_client_key;
    credential.ca_data = resolved.ca_data.clone();
    credential.token = resolved.token.clone();
    credential.cert_data = resolved.cert_data.clone();
    credential.key_data = resolved.key_data.clone();
    credential.tls_server_name = resolved.tls_server_name.clone();
    credential
}

fn single_origin(origin: KnowledgeProvenance) -> BTreeSet<KnowledgeProvenance> {
    BTreeSet::from([origin])
}

fn clusters_match(a: &K8sCluster, b: &K8sCluster) -> bool {
    match (a.server.as_deref(), b.server.as_deref()) {
        (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() => a == b,
        _ => a.name.eq_ignore_ascii_case(&b.name),
    }
}

fn credentials_match(a: &K8sCredential, b: &K8sCredential) -> bool {
    a.endpoint == b.endpoint && a.context_name == b.context_name && a.user_name == b.user_name
}

fn deduplicate_initial_clusters(
    initial: &mut InitialKnowledge,
) -> std::collections::HashMap<ran_domain::EntityId, ran_domain::EntityId> {
    let mut deduplicated: Vec<InitialClusterKnowledge> = Vec::new();
    let mut aliases = std::collections::HashMap::new();

    for mut entry in std::mem::take(&mut initial.clusters) {
        let original_id = entry.cluster.entity_id();
        if let Some(existing) = deduplicated
            .iter_mut()
            .find(|existing| clusters_match(&existing.cluster, &entry.cluster))
        {
            if existing.cluster.server.is_none() {
                existing.cluster.server = entry.cluster.server.take();
            }
            if existing.cluster.context_name.is_none() {
                existing.cluster.context_name = entry.cluster.context_name.take();
            }
            existing.provenance.extend(entry.provenance);
            aliases.insert(original_id, existing.cluster.entity_id());
        } else {
            aliases.insert(original_id.clone(), original_id);
            deduplicated.push(entry);
        }
    }

    initial.clusters = deduplicated;
    for credential in &mut initial.kubeconfigs {
        if let Some(preferred) = aliases.get(&credential.cluster_id) {
            credential.cluster_id = preferred.clone();
        }
    }
    aliases
}

/// Best-effort hostname of the machine running Ran, used as the display name of
/// the operator-host entity so it is obvious which host holds the kubeconfig.
/// Falls back to the `HOSTNAME`/`HOST` environment variables, then `None` (the
/// campaign then uses a generic label).
fn local_hostname() -> Option<String> {
    let clean = |raw: String| {
        let name = raw.trim().to_string();
        (!name.is_empty()).then_some(name)
    };

    if let Ok(output) = std::process::Command::new("hostname").output() {
        if output.status.success() {
            if let Some(name) = clean(String::from_utf8_lossy(&output.stdout).into_owned()) {
                return Some(name);
            }
        }
    }

    std::env::var("HOSTNAME")
        .ok()
        .and_then(&clean)
        .or_else(|| std::env::var("HOST").ok().and_then(&clean))
}

/// Which of the armory's tools are installed on the machine running Ran.
///
/// The probe list comes from the armory itself - every `tool` a procedure
/// names, minus the tool *slot* names, which are abstract (`http-request`) and
/// never binaries. Being armory-driven means a TTP that introduces a new tool
/// is probed without touching this function.
///
/// Every probed tool gets an entry: `Present(path)` or `Absent`. Recording the
/// absent ones matters - it is the difference between "we know it is missing"
/// and "we never looked", and the readiness scoring treats those differently.
fn local_tool_binaries(armory: &Armory) -> HashMap<String, BinaryPresence> {
    let slots: HashSet<&str> = armory
        .ttps()
        .iter()
        .filter_map(|ttp| ttp.tool_slot.as_deref())
        .collect();

    let tools: BTreeSet<&str> = armory
        .ttps()
        .iter()
        .flat_map(|ttp| ttp.procedures.iter())
        .filter_map(|procedure| procedure.tool.as_deref())
        .map(str::trim)
        .filter(|tool| !tool.is_empty() && !slots.contains(tool))
        .collect();

    let binaries: HashMap<String, BinaryPresence> = tools
        .into_iter()
        .map(|tool| {
            let presence = match which(tool) {
                Some(path) => BinaryPresence::Present(path.display().to_string()),
                None => BinaryPresence::Absent,
            };
            (tool.to_string(), presence)
        })
        .collect();

    let present = binaries
        .values()
        .filter(|p| matches!(p, BinaryPresence::Present(_)))
        .count();
    info!(
        probed = binaries.len(),
        present, "probed operator-host tools on PATH"
    );
    binaries
}

/// Bind the local kubeconfig-read action to the exact file selected at startup.
/// The TTP remains an ordinary local shell procedure; this only supplies its
/// application-specific default before callers receive or execute the action.
fn configure_local_kubeconfig_default(armory: &mut Armory, kubeconfig_path: &Path) {
    let Some(ttp) = armory.get_ttp_mut("read-local-kubeconfig") else {
        return;
    };
    let path = kubeconfig_path.display().to_string();
    for param in &mut ttp.params {
        if param.name == "PATH" && param.default.is_empty() {
            param.default = path.clone();
        }
    }
}

/// Installs the `ring` crypto provider unless one is already installed.
///
/// `reqwest` is built with `rustls-no-provider`, which keeps the `aws-lc-rs`
/// C library out of the build. The cost is that it panics rather than erroring
/// when no provider is registered, so anything constructing an HTTPS client
/// has to register one first. Binaries do this in `main`; this keeps library
/// consumers from tripping over it. `install_default` returns `Err` when a
/// provider is already set, which is the normal case and not a problem.
fn ensure_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// First executable named `tool` on `PATH`, or `None`.
///
/// Deliberately not a `which` subprocess: this runs for every armory tool at
/// startup, and reading `PATH` is both faster and free of shell quoting.
fn which(tool: &str) -> Option<PathBuf> {
    // A name with a separator is a path, not something to search for.
    // `/` counts on every platform; Windows also accepts `\`.
    if tool.contains('/') || tool.contains(std::path::MAIN_SEPARATOR) {
        return None;
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(tool))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        std::fs::metadata(path)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    }
    // Windows has no executable bit: being a file is as much as a PATH scan
    // can tell us.
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// Non-loopback IPs of the machine running Ran.
///
/// Loopback and IPv6 link-local addresses are dropped: nothing outside this
/// machine can reach them, so they are noise in a graph about reachability.
/// Everything else is kept, including VPN and container-bridge addresses:
/// these are observations, and picking a callback address out of them depends
/// on the return path from a specific target, which this cannot know.
fn local_ips() -> Vec<IpAddr> {
    let interfaces = match if_addrs::get_if_addrs() {
        Ok(interfaces) => interfaces,
        Err(error) => {
            warn!(%error, "could not enumerate local network interfaces");
            return Vec::new();
        }
    };

    let mut ips: Vec<IpAddr> = interfaces
        .into_iter()
        .map(|interface| interface.addr.ip())
        .filter(|ip| !ip.is_loopback() && !is_link_local(ip))
        .collect();
    ips.sort();
    ips.dedup();
    info!(count = ips.len(), ?ips, "collected operator-host IPs");
    ips
}

fn is_link_local(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        // `Ipv6Addr::is_unicast_link_local` is still unstable, so match fe80::/10.
        IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// Build a Kubernetes client for every context in the local kubeconfig, keyed
/// by the `K8sCredential` entity id the output parser derives for that context
/// (`campaign::credential_from_resolved`). This lets "Authenticate As" a
/// non-current context actually authenticate as that identity. Contexts whose
/// client cannot be constructed (e.g. exec/auth-provider plugins) are skipped -
/// they remain visible as knowledge but are not switchable.
async fn build_k8s_client_registry(
    kubeconfig_path: &std::path::Path,
) -> std::collections::HashMap<String, Client> {
    let mut registry = std::collections::HashMap::new();
    let contexts = match k8s::resolve_all_kubeconfig_contexts_from_path(kubeconfig_path) {
        Ok(contexts) => contexts,
        Err(error) => {
            warn!(%error, "failed to enumerate kubeconfig contexts; only the current context will be usable");
            return registry;
        }
    };
    for resolved in &contexts {
        match Client::from_resolved_kubeconfig(resolved).await {
            Ok(client) => {
                let context_id = campaign::credential_from_resolved(resolved, None)
                    .entity_id()
                    .0;
                let file_id =
                    campaign::credential_from_resolved(resolved, kubeconfig_path.to_str())
                        .entity_id()
                        .0;
                registry.insert(context_id, client.clone());
                registry.insert(file_id, client);
            }
            Err(error) => {
                warn!(
                    context = %resolved.context_name,
                    %error,
                    "failed to build client for kubeconfig context; identity will not be switchable"
                );
            }
        }
    }
    info!(
        contexts = contexts.len(),
        clients = registry.len(),
        "built per-context Kubernetes client registry"
    );
    registry
}

fn build_initial_knowledge(seeds: &[SeedKnowledgeConfig]) -> Result<InitialKnowledge> {
    let mut initial = InitialKnowledge::default();
    let mut cluster_aliases: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();

    // Register declared cluster aliases first so credential entries are order-independent.
    for seed in seeds {
        let SeedKnowledgeConfig::Cluster(config) = seed else {
            continue;
        };
        let cluster = K8sCluster::new(config.name.as_deref().unwrap_or(&config.id))
            .with_id(&config.id)
            .with_context_name(config.context_name.clone())
            .with_server(config.server.clone());
        if let Some(existing) = initial.clusters.iter().find(|entry| {
            entry.cluster.entity_id() == cluster.entity_id()
                && entry.cluster.server != cluster.server
        }) {
            anyhow::bail!(
                "cluster seeds '{}' and '{}' resolve to the same entity with conflicting servers",
                existing.cluster.entity_id(),
                config.id
            );
        }
        if let Some((idx, entry)) = initial
            .clusters
            .iter_mut()
            .enumerate()
            .find(|(_, entry)| clusters_match(&entry.cluster, &cluster))
        {
            entry.provenance.insert(config.provenance);
            cluster_aliases.insert(config.id.clone(), idx);
        } else {
            cluster_aliases.insert(config.id.clone(), initial.clusters.len());
            initial.clusters.push(InitialClusterKnowledge {
                cluster,
                provenance: single_origin(config.provenance),
            });
        }
    }

    for seed in seeds {
        let SeedKnowledgeConfig::Credential(config) = seed else {
            continue;
        };
        let resolved = resolve_kubeconfig(&config.path, config.context.as_deref())?;
        let resolved_cluster = K8sCluster::new(&resolved.cluster_name)
            .with_context_name(Some(resolved.context_name.clone()))
            .with_server(resolved.server.clone())
            .with_tls_server_name(resolved.tls_server_name.clone());

        let cluster_idx = if let Some(alias) = config.cluster.as_deref() {
            let idx = *cluster_aliases.get(alias).ok_or_else(|| {
                anyhow::anyhow!(
                    "seed credential '{}' references unknown cluster '{}'",
                    config.id,
                    alias
                )
            })?;
            let declared = &mut initial.clusters[idx];
            if let (Some(expected), Some(actual)) = (
                declared.cluster.server.as_deref(),
                resolved.server.as_deref(),
            ) {
                if expected != actual {
                    anyhow::bail!(
                        "seed credential '{}' resolves to server '{}' but cluster '{}' declares '{}'",
                        config.id,
                        actual,
                        alias,
                        expected
                    );
                }
            }
            if declared.cluster.server.is_none() {
                declared.cluster.server = resolved.server.clone();
            }
            if declared.cluster.context_name.is_none() {
                declared.cluster.context_name = Some(resolved.context_name.clone());
            }
            declared.provenance.insert(config.provenance);
            idx
        } else if let Some((idx, entry)) = initial
            .clusters
            .iter_mut()
            .enumerate()
            .find(|(_, entry)| clusters_match(&entry.cluster, &resolved_cluster))
        {
            entry.provenance.insert(config.provenance);
            idx
        } else {
            let idx = initial.clusters.len();
            initial.clusters.push(InitialClusterKnowledge {
                cluster: resolved_cluster,
                provenance: single_origin(config.provenance),
            });
            idx
        };

        let credential = credential_from_resolved(&resolved, &config.id);
        if let Some(existing) = initial
            .kubeconfigs
            .iter_mut()
            .find(|entry| credentials_match(&entry.credential, &credential))
        {
            existing.provenance.insert(config.provenance);
        } else {
            initial.kubeconfigs.push(InitialKubeconfigKnowledge {
                credential,
                cluster_id: initial.clusters[cluster_idx].cluster.entity_id(),
                provenance: single_origin(config.provenance),
            });
        }
    }

    // Ran's own kubeconfig is no longer seeded here as the active identity.
    // It is discovered at runtime via the Read Local Kubeconfig TTP, which
    // targets the operator host and emits the active credential + cluster.
    // Only scenario seeds (declared above) contribute initial knowledge.
    deduplicate_initial_clusters(&mut initial);

    Ok(initial)
}

#[cfg(test)]
mod initial_knowledge_tests {
    use super::*;
    use crate::config::{SeedClusterConfig, SeedCredentialConfig};

    const KUBECONFIG: &str = r#"apiVersion: v1
kind: Config
clusters:
- name: demo
  cluster:
    server: https://demo.example
contexts:
- name: demo-context
  context:
    cluster: demo
    user: developer
    namespace: default
current-context: demo-context
users:
- name: developer
  user:
    token: secret
"#;

    #[test]
    fn seeded_kubeconfig_credential_registers_as_knowledge_only() {
        // Ran's own kubeconfig is no longer auto-seeded as the active identity;
        // it is discovered at runtime via the Read Local Kubeconfig TTP. Only
        // scenario seeds contribute initial knowledge, and they are never active.
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config");
        std::fs::write(&path, KUBECONFIG).unwrap();
        let seeds = vec![
            SeedKnowledgeConfig::Cluster(SeedClusterConfig {
                id: "target-cluster".into(),
                name: None,
                server: None,
                context_name: None,
                provenance: KnowledgeProvenance::Scenario,
            }),
            SeedKnowledgeConfig::Credential(SeedCredentialConfig {
                credential_type: "kubeconfig".into(),
                id: "developer-kubeconfig".into(),
                path,
                context: None,
                cluster: Some("target-cluster".into()),
                provenance: KnowledgeProvenance::Scenario,
            }),
        ];

        let initial = build_initial_knowledge(&seeds).unwrap();
        assert_eq!(initial.clusters.len(), 1);
        assert_eq!(
            initial.clusters[0].cluster.id.as_deref(),
            Some("target-cluster")
        );
        assert_eq!(initial.kubeconfigs.len(), 1);
        assert!(
            !initial.kubeconfigs[0].credential.active,
            "seed credentials are knowledge-only, never active"
        );
        assert_eq!(
            initial.kubeconfigs[0]
                .credential
                .default_namespace
                .as_deref(),
            Some("default")
        );
        assert_eq!(
            initial.kubeconfigs[0].credential.entity_name(),
            "developer-kubeconfig"
        );
        assert_eq!(
            initial.kubeconfigs[0].provenance,
            BTreeSet::from([KnowledgeProvenance::Scenario])
        );
    }

    #[test]
    fn conflicting_declared_cluster_fails_initialization() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config");
        std::fs::write(&path, KUBECONFIG).unwrap();
        let seeds = vec![
            SeedKnowledgeConfig::Cluster(SeedClusterConfig {
                id: "target".into(),
                name: None,
                server: Some("https://other.example".into()),
                context_name: None,
                provenance: KnowledgeProvenance::Scenario,
            }),
            SeedKnowledgeConfig::Credential(SeedCredentialConfig {
                credential_type: "kubeconfig".into(),
                id: "developer".into(),
                path,
                context: None,
                cluster: Some("target".into()),
                provenance: KnowledgeProvenance::Scenario,
            }),
        ];

        assert!(build_initial_knowledge(&seeds).is_err());
    }
}

// ---------------------------------------------------------------------------
// Server bootstrap
// ---------------------------------------------------------------------------

/// Configuration required to start the Ran emulation server.
pub struct ServerConfig {
    /// Path to kubeconfig file. Defaults to the standard kubeconfig location.
    pub kubeconfig: Option<PathBuf>,
    /// Path to the armory TTPs directory. Defaults to `./armory/TTPs`.
    pub armory_dir: Option<PathBuf>,
    /// IP address to listen on.
    pub host: std::net::IpAddr,
    /// TCP port to listen on.
    pub port: u16,
    /// Namespace visibility filter loaded from `ran.yaml`.
    pub namespace_filter: NamespaceFilter,
    /// TTP availability configuration loaded from `ran.yaml`.
    pub ttps: TtpConfig,
    /// Action-selection scoring configuration loaded from `ran.yaml`.
    pub scoring: config::ScoringConfig,
    /// Path to the config file, used to locate the scoring sidecar
    /// (`ran.scoring.yaml`). Defaults to `ran.yaml` when `None`.
    pub config_path: Option<PathBuf>,
    /// Optional plan YAML to execute automatically once the server is up - an
    /// alternative to `POST /api/plans`. When the plan finishes, the operator is
    /// offered cleanup (or it runs automatically if `auto_cleanup` is set), and
    /// the server shuts down after cleanup completes.
    pub plan: Option<PathBuf>,
    /// Run cleanup automatically when the launch-time plan finishes, instead of
    /// prompting on the terminal. Only meaningful together with `plan`.
    pub auto_cleanup: bool,
    /// Directory the web UI lists pre-defined plans from (`ran.yaml`'s
    /// `plans.dir`, defaulting to `plans` in the current working directory).
    pub plans_dir: PathBuf,
    /// Scenario knowledge loaded from the existing ran.yaml configuration.
    pub seed_knowledge: Vec<SeedKnowledgeConfig>,
    /// Optional private/full KubeTier catalog; defaults to bundled metadata.
    pub kubetier_catalog: Option<PathBuf>,
}

/// Locate the scoring sidecar file (tuned-profile persistence) next to the
/// config file: e.g. `ran.yaml` → `ran.scoring.yaml`.
fn scoring_sidecar_path(config_path: Option<&std::path::Path>) -> PathBuf {
    config_path
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("ran.yaml"))
        .with_extension("scoring.yaml")
}

/// Load a persisted decision log (one JSON [`utility_ai::DecisionPoint`] per
/// line). Missing file → empty log; unparseable lines are skipped with a warning
/// so a partially-corrupt log doesn't lose everything.
fn load_decision_log(path: &std::path::Path) -> Vec<utility_ai::DecisionPoint> {
    let Ok(data) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (i, line) in data.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<utility_ai::DecisionPoint>(line) {
            Ok(dp) => out.push(dp),
            Err(e) => {
                warn!(path = %path.display(), line = i + 1, error = %e, "skipping unparseable decision log entry")
            }
        }
    }
    out
}

fn load_sidecar_profile(path: &std::path::Path) -> Option<utility_ai::Profile> {
    let data = std::fs::read(path).ok()?;
    match serde_yaml::from_slice::<utility_ai::Profile>(&data) {
        Ok(p) => Some(p),
        Err(e) => {
            warn!(path = %path.display(), error = %e, "ignoring unparseable scoring sidecar");
            None
        }
    }
}

impl AppState {
    async fn stage_live_initial_access_target(
        &self,
        request: &ExecuteActionRequest,
    ) -> Result<(), ExecuteActionError> {
        let Some(ttp) = self.armory.get_ttp(&request.action_id) else {
            return Ok(());
        };
        if ttp.id != armory::VALID_ACCOUNTS_KUBECONFIG_ID {
            return Ok(());
        }

        let (namespace, pod_name) = parse_pod_target_id(&request.target_id)
            .map_err(|error| ExecuteActionError::InvalidInput(error.to_string()))?;
        let pod_id = ran_domain::EntityId::new(&request.target_id);
        let already_staged = self
            .campaign
            .read()
            .map_err(|_| {
                ExecuteActionError::InvariantViolation("campaign lock poisoned".to_string())
            })?
            .contains_entity::<Pod>(&pod_id);
        if already_staged {
            return Ok(());
        }

        let Some(k8s) = self.k8s.as_ref() else {
            return Err(ExecuteActionError::InvalidInput(
                "cannot stage live initial-access target: no active Kubernetes client (read the local kubeconfig or restart with --kubeconfig)".to_string(),
            ));
        };
        let candidates = k8s
            .get_running_pods(Some(&namespace))
            .await
            .map_err(|error| ExecuteActionError::NotFound(error.to_string()))?;
        require_ready_initial_access_pod(&candidates, &request.target_id)?;

        let mut campaign = self.campaign.write().map_err(|_| {
            ExecuteActionError::InvariantViolation("campaign lock poisoned".to_string())
        })?;
        if !campaign.contains_entity::<Pod>(&pod_id) {
            campaign.stage_initial_access_pod(&pod_name, &namespace);
            info!(target_id = %request.target_id, "staged live initial-access Pod");
        }
        Ok(())
    }

    fn record_preparation_error(
        &self,
        request: &ExecuteActionRequest,
        error: ExecuteActionError,
    ) -> ApiError {
        let mut campaign = match self.campaign.write() {
            Ok(campaign) => campaign,
            Err(_) => return ApiError::internal("campaign lock poisoned"),
        };
        let (record, ttp) = campaign.record_preparation_failure(request, &self.armory, &error);
        drop(campaign);
        let record_id = record.id.clone();

        let _ = self.campaign_events.publish(CampaignEvent::TtpExecuted {
            participant: record.participant.clone(),
            started_at_ms: record.started_at_ms,
            is_cleanup: record.is_cleanup,
            cmd_id: record.id,
            action_id: record.ttp_id,
            target_id: record.target_id,
            exec_system_id: record.exec_system_id,
            ttp: Box::new(ttp),
            args: record.args,
            success: false,
            partial: false,
            fail_reason: record.fail_reason,
            results: record.results,
            exit_code: -1,
        });

        let mut api_error = match error {
            ExecuteActionError::InvalidInput(message) => ApiError::bad_request(message),
            ExecuteActionError::NotFound(message) => ApiError::not_found(message),
            ExecuteActionError::NoExecChannel(message) => ApiError {
                status: axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                body: api::ErrorResponse {
                    error: message,
                    details: None,
                    id: None,
                    cmd_id: None,
                },
            },
            ExecuteActionError::InvariantViolation(message) => ApiError::internal(message),
        };
        api_error.body.id = Some(record_id.clone());
        api_error.body.cmd_id = Some(record_id);
        api_error
    }
}

/// Start the Ran emulation API server. This is the primary entry point for
/// the app layer; the CLI calls this after argument parsing.
/// API, SSE and MCP routes, with the frontend as fallback. Only the frontend
/// fallback is compressed, so API responses and the SSE stream never are.
pub fn router(state: AppState, mcp_config: api::McpConfig) -> Router {
    api::router_with_sse_and_mcp(state, mcp_config).fallback_service(api::frontend_router())
}

pub async fn start(cfg: ServerConfig) -> Result<()> {
    let participants = api::participant::Participants::load(
        cfg.config_path
            .clone()
            .unwrap_or_else(|| PathBuf::from("ran.yaml"))
            .with_extension("participants.json"),
    )
    .map_err(anyhow::Error::msg)?;
    let kubeconfig_path = kubeconfig_path_or_err(cfg.kubeconfig)?;
    let active_kubeconfig = resolve_kubeconfig(kubeconfig_path.clone(), None)?;
    // Startup no longer aborts when the active kubeconfig context cannot
    // authenticate (e.g. an exec-auth plugin like `aws eks get-token` fails).
    // The design record for read-local-kubeconfig deliberately boots with just
    // OperatorHost + C2; a broken current-context should therefore log a
    // warning and let the server come up so the operator can still browse the
    // UI, read the local kubeconfig via TTP, or switch to a working context.
    let k8s = match Client::from_resolved_kubeconfig(&active_kubeconfig).await {
        Ok(client) => Some(client),
        Err(error) => {
            warn!(
                context = %active_kubeconfig.context_name,
                kubeconfig = %kubeconfig_path.display(),
                %error,
                "failed to authenticate the active kubeconfig context; \
                 cluster-facing actions will fail until a working context is \
                 loaded (via read-local-kubeconfig or --kubeconfig)"
            );
            None
        }
    };
    let mut initial_knowledge = build_initial_knowledge(&cfg.seed_knowledge)?;
    initial_knowledge.operator_host_name = local_hostname();
    initial_knowledge.operator_host_ips = local_ips();
    let (mut armory, user_armory_dir) = load_armory(cfg.armory_dir, &cfg.ttps.disabled)?;
    configure_local_kubeconfig_default(&mut armory, &kubeconfig_path);
    initial_knowledge.operator_host_binaries = local_tool_binaries(&armory);
    let kubetier_catalog = kubetier::Catalog::load(cfg.kubetier_catalog.as_deref())?;
    info!(
        permissions = kubetier_catalog.permissions.len(),
        roles = kubetier_catalog.roles.len(),
        full = kubetier_catalog.full,
        "loaded offline KubeTier catalog"
    );

    // External script parsers live in armory/parsers/ (sibling to TTPs/).
    // Only available when the user provides an armory directory.
    let external_parser: Option<Arc<dyn ExternalParser>> =
        user_armory_dir.as_deref().and_then(|ttps_dir| {
            let parsers_dir = ttps_dir.parent().unwrap_or(ttps_dir).join("parsers");
            if parsers_dir.is_dir() {
                info!(dir = %parsers_dir.display(), "script parser directory found");
                Some(Arc::new(ScriptParserRunner::new(parsers_dir)) as Arc<dyn ExternalParser>)
            } else {
                info!(dir = %parsers_dir.display(), "no script parser directory; external parsers disabled");
                None
            }
        });

    let campaign = Arc::new(RwLock::new(Campaign::bootstrap_with_knowledge(
        "Ran",
        initial_knowledge.clone(),
    )));

    let k8s_client_registry = build_k8s_client_registry(&kubeconfig_path).await;
    let (c2_handle, c2_events, c2_manager) =
        C2Manager::new_with_limits(C2_RUNTIME_LIMITS, k8s.clone(), k8s_client_registry);
    let campaign_events = CampaignEventBus::new(256);

    tokio::spawn(c2_manager.run());
    spawn_c2_event_processor_with_external_parser(
        campaign.clone(),
        c2_events,
        campaign_events.clone(),
        external_parser,
    );
    let sse_campaign_rx = campaign_events.subscribe();

    // Base profile from ran.yaml; if a tuned sidecar exists, it overrides it.
    let scoring_base = cfg.scoring.to_profile();
    let sidecar = scoring_sidecar_path(cfg.config_path.as_deref());
    let live_profile = load_sidecar_profile(&sidecar).unwrap_or_else(|| scoring_base.clone());
    if live_profile.name == "tuned" {
        info!(path = %sidecar.display(), "loaded tuned scoring profile from sidecar");
    }

    let state = AppState::new(
        k8s,
        campaign,
        c2_handle,
        armory,
        cfg.namespace_filter,
        live_profile,
        scoring_base,
        Some(sidecar),
        cfg.scoring.enabled,
        cfg.scoring.tuning_ui,
        "Ran".to_string(),
        initial_knowledge,
        campaign_events.clone(),
        cfg.plans_dir.clone(),
        kubetier_catalog,
    )
    .with_participants(participants);
    tokio::spawn(bridge_campaign_events_to_sse(
        sse_campaign_rx,
        state.sse_events.clone(),
    ));

    let campaign_entity_count = state
        .campaign
        .read()
        .map(|c| c.entity_count())
        .unwrap_or_default();
    let armory_count = state.armory.ttps().len();

    let mcp_parsers_dir = user_armory_dir
        .as_deref()
        .map(|d| d.parent().unwrap_or(d).join("parsers"))
        .filter(|p| p.is_dir());

    let mcp_config = api::McpConfig {
        campaign_events: campaign_events.clone(),
        parsers_dir: mcp_parsers_dir,
    };

    // Clone the state for the launch-time plan runner before the router takes
    // ownership of it. Cheap - AppState is a bundle of Arcs.
    let orchestrator_state = state.clone();

    let addr = SocketAddr::new(cfg.host, cfg.port);
    let app = router(state, mcp_config);

    info!("starting emulate API server");
    info!(kubeconfig = %kubeconfig_path.display(), "using kubeconfig");
    info!(
        armory_dir = %user_armory_dir.as_deref().map(|p| p.display().to_string()).unwrap_or_else(|| "<bundled>".to_string()),
        armory_ttps = armory_count,
        "armory loaded"
    );
    info!(
        campaign_entities = campaign_entity_count,
        "campaign initialized"
    );
    info!(%addr, "listening");

    let listener = tokio::net::TcpListener::bind(addr).await?;

    // Programmatic shutdown trigger, fired by the launch-time plan runner once
    // cleanup is done. Ctrl-C still works independently.
    let shutdown = Arc::new(tokio::sync::Notify::new());

    if let Some(plan_path) = cfg.plan.clone() {
        let events = campaign_events.clone();
        let trigger = shutdown.clone();
        tokio::spawn(run_launch_plan(
            orchestrator_state,
            events,
            plan_path,
            cfg.auto_cleanup,
            trigger,
        ));
    }

    let shutdown_fut = {
        let shutdown = shutdown.clone();
        async move {
            tokio::select! {
                _ = shutdown_signal() => {}
                _ = shutdown.notified() => info!("shutting down after plan cleanup"),
            }
        }
    };

    // Race the server against the shutdown signal. `with_graceful_shutdown` alone
    // is not enough: it stops accepting new connections but waits for *all* open
    // ones (including long-lived SSE streams) to drain before returning, so the
    // process would hang indefinitely when the browser is still connected. By
    // selecting directly, we drop the server - and close every connection - the
    // moment the signal fires.
    tokio::select! {
        result = axum::serve(listener, app) => { result?; }
        _ = shutdown_fut => { info!("server stopped"); }
    }

    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    info!("received shutdown signal");
}

/// Wait until cluster discovery has populated the campaign and stopped growing,
/// so a launch-time plan's first targets resolve. Bounded to ~20s.
async fn wait_for_discovery(state: &AppState) {
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(20);
    let mut last = 0usize;
    let mut stable = 0u8;
    loop {
        let count = state.campaign.read().map(|c| c.entity_count()).unwrap_or(0);
        // Bootstrap starts with 2 entities (Cluster + C2). Consider discovery
        // settled only once at least one additional entity appears.
        if count > 2 && count == last {
            stable += 1;
            if stable >= 3 {
                break;
            }
        } else {
            stable = 0;
        }
        last = count;
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
    }
    info!(entities = last, "cluster discovery settled; launching plan");
}

/// Seed campaign Pod entities for the root steps of a plan (steps with no
/// `depends_on`). Only pods in the step's declared namespace whose names match
/// the step's target pattern are inserted - everything else stays undiscovered
/// so the emulation can find it organically.
/// Recursively collect files with a `.yaml`/`.yml` extension under `dir`,
/// appending their absolute paths to `out`. Symlinked directories are not
/// followed. Propagates the top-level read error (so a missing plans directory
/// surfaces as `NotFound`); errors reading nested subdirectories are logged and
/// skipped so one unreadable folder doesn't hide the rest.
fn collect_yaml_files(dir: &std::path::Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            if let Err(e) = collect_yaml_files(&path, out) {
                warn!(path = %path.display(), error = %e, "failed to read plans subdirectory; skipping");
            }
        } else if file_type.is_file() {
            let is_yaml = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("yaml") || e.eq_ignore_ascii_case("yml"))
                .unwrap_or(false);
            if is_yaml {
                out.push(path);
            }
        }
    }
    Ok(())
}

/// Resolve a (possibly nested) plan filename against the plans directory,
/// rejecting anything that could escape it. Subdirectory separators are allowed;
/// absolute paths and `..` components are not.
fn resolve_plan_path(plans_dir: &std::path::Path, filename: &str) -> Result<PathBuf, ApiError> {
    use std::path::Component;
    let rel = PathBuf::from(filename);
    let invalid = filename.is_empty()
        || rel
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir));
    if invalid {
        return Err(ApiError::bad_request(format!(
            "invalid plan filename: {filename}"
        )));
    }
    Ok(plans_dir.join(&rel))
}

async fn seed_initial_access_targets(state: &AppState, plan: &planner::PlanDefinition) {
    // Collect unique (namespace, pattern) pairs from root steps.
    let root_targets: Vec<_> = plan
        .steps
        .iter()
        .filter(|s| s.depends_on.is_empty())
        .filter_map(|s| {
            let ns = s.target.namespace.as_deref().filter(|n| !n.is_empty())?;
            let kind = s.target.kind.to_ascii_lowercase();
            if !kind.is_empty() && kind != "pod" {
                return None; // only pod targets need seeding
            }
            let pattern = if s.target.name.is_empty() {
                ".*".to_string()
            } else {
                s.target.name.clone()
            };
            Some((s.id.clone(), ns.to_string(), pattern))
        })
        .collect();

    for (step_id, ns, pattern) in root_targets {
        // Build a fake entity-id list from cluster pods and use the planner's
        // resolver to match names - avoids a direct `regex` dep in this crate.
        let Some(k8s) = state.k8s.as_ref() else {
            warn!(step_id = %step_id, namespace = %ns,
                "no active Kubernetes client; skipping initial target seed");
            continue;
        };
        let pods = match k8s.get_running_pods(Some(&ns)).await {
            Ok(p) => p,
            Err(e) => {
                warn!(step_id = %step_id, namespace = %ns, error = %e,
                    "failed to query cluster for initial target seed");
                continue;
            }
        };
        let candidate_ids: Vec<String> = pods
            .iter()
            .filter(|pod| pod.ready == Some(true))
            .map(|p| {
                let pod_ns = p.namespace.as_deref().unwrap_or(&ns);
                format!("ns/{}/pod/{}", pod_ns, p.name)
            })
            .collect();

        let query = planner::TargetQuery {
            namespace: Some(ns.clone()),
            name: pattern.clone(),
            select: Some(planner::SelectStrategy::All),
            ..Default::default()
        };
        let matched = planner::resolve_target(&query, &candidate_ids);

        if matched.is_empty() {
            warn!(step_id = %step_id, namespace = %ns, pattern = %pattern,
                "no cluster pods matched initial access target pattern");
            continue;
        }

        let mut campaign = match state.campaign.write() {
            Ok(c) => c,
            Err(_) => break,
        };

        for entity_id in &matched {
            // entity_id is "ns/<ns>/pod/<name>"
            let pod_name = entity_id.rsplit('/').next().unwrap_or_default();
            campaign.stage_initial_access_pod(pod_name, &ns);
            info!(step_id = %step_id, pod = %pod_name, namespace = %ns,
                "seeded initial access target from cluster");
        }
    }
}

enum PromptAnswer {
    Yes,
    No,
    Interrupted,
}

/// Prompt the operator on the terminal for a yes/no answer.
///
/// Returns `No` on EOF / non-interactive stdin.
async fn prompt_yes_no(prompt: &str) -> PromptAnswer {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let mut stdout = tokio::io::stdout();
    let _ = stdout.write_all(prompt.as_bytes()).await;
    let _ = stdout.flush().await;

    let mut line = String::new();
    let mut stdin_reader = BufReader::new(tokio::io::stdin());

    // Keep the prompt responsive to Ctrl-C so launch-time plan flows cannot
    // get stuck waiting on stdin after shutdown has already started.
    let read_result = tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            info!("cleanup prompt interrupted by shutdown signal");
            return PromptAnswer::Interrupted;
        }
        res = stdin_reader.read_line(&mut line) => res,
    };

    if read_result.unwrap_or(0) == 0 {
        return PromptAnswer::No;
    }

    if matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        PromptAnswer::Yes
    } else {
        PromptAnswer::No
    }
}

/// Run a plan supplied on the CLI: wait for discovery, execute it, wait for it
/// to finish, then offer/auto-run cleanup and trigger shutdown afterwards.
async fn run_launch_plan(
    state: AppState,
    events_bus: CampaignEventBus,
    plan_path: PathBuf,
    auto_cleanup: bool,
    shutdown: Arc<tokio::sync::Notify>,
) {
    let yaml = match std::fs::read_to_string(&plan_path) {
        Ok(y) => y,
        Err(e) => {
            error!(path = %plan_path.display(), error = %e, "failed to read plan file");
            return;
        }
    };

    // Parse the plan to find root steps and seed only their matching pods from
    // the live cluster. Everything else stays undiscovered until the emulation
    // finds it, preserving the discovery narrative.
    if let Ok(plan) = serde_yaml::from_str::<planner::PlanDefinition>(&yaml) {
        seed_initial_access_targets(&state, &plan).await;
    }

    wait_for_discovery(&state).await;

    // Subscribe before dispatching so we don't miss the completion event.
    let mut events = events_bus.subscribe();

    let plan_id = match state.execute_plan(yaml, None).await {
        Ok(id) => id,
        Err(e) => {
            error!(error = %e.body.error, "failed to start launch-time plan");
            return;
        }
    };
    info!(%plan_id, "launch-time plan started");

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                info!(%plan_id, "launch-time plan runner interrupted by shutdown signal");
                return;
            }
            result = events.recv() => {
                match result {
                    Ok(CampaignEvent::PlanComplete { plan_id: done }) if done == plan_id => break,
                    Ok(_) => continue,
                    Err(_) => {
                        warn!("event bus closed before plan completed");
                        return;
                    }
                }
            }
        }
    }
    info!(%plan_id, "launch-time plan complete");

    let do_cleanup = if auto_cleanup {
        info!("--cleanup set: running cleanup automatically");
        true
    } else {
        match prompt_yes_no("\nPlan complete. Run cleanup and shut down? [y/N] ").await {
            PromptAnswer::Yes => true,
            PromptAnswer::No => false,
            PromptAnswer::Interrupted => {
                info!("cleanup prompt interrupted; shutting down emulation");
                shutdown.notify_one();
                return;
            }
        }
    };

    if !do_cleanup {
        info!("leaving emulation running for inspection; press Ctrl-C to stop");
        return;
    }

    if let Err(e) = state.run_cleanup().await {
        error!(error = %e.body.error, "cleanup failed; leaving emulation running");
        return;
    }

    info!("cleanup complete; stopping emulation");
    shutdown.notify_one();
}

/// Resolve the armory and the directory to search for external parsers.
///
/// Release builds (`bundled-armory`): built-in TTPs are always loaded; if
/// `armory_dir` is given, its TTPs are appended.
///
/// Dev builds: loads exclusively from `armory_dir` or the default
/// `./armory/TTPs` fallback.
///
/// The returned `PathBuf` is the user directory (if any), used to locate the
/// sibling `parsers/` directory for external script parsers.
fn load_armory(
    armory_dir: Option<PathBuf>,
    disabled_ttps: &[String],
) -> Result<(Armory, Option<PathBuf>)> {
    #[cfg(not(feature = "bundled-armory"))]
    let resolved_dir = Some(armory_dir.unwrap_or_else(|| {
        std::env::current_dir()
            .unwrap_or_default()
            .join("armory")
            .join("TTPs")
    }));

    #[cfg(feature = "bundled-armory")]
    let resolved_dir = armory_dir;

    let mut armory = Armory::load(resolved_dir.as_deref())?;
    armory.disable_ttps(disabled_ttps);
    Ok((armory, resolved_dir))
}

// ---------------------------------------------------------------------------
// Trigger - atomic one-shot execution mode
// ---------------------------------------------------------------------------

/// Configuration for a single atomic TTP execution (`ran trigger`).
pub struct TriggerConfig {
    /// Path to kubeconfig file. Defaults to the standard kubeconfig location.
    pub kubeconfig: Option<PathBuf>,
    /// Path to the armory TTPs directory. Defaults to `./armory/TTPs`.
    pub armory_dir: Option<PathBuf>,
    /// Namespace visibility filter loaded from `ran.yaml`.
    pub namespace_filter: NamespaceFilter,
    /// TTP availability configuration loaded from `ran.yaml`.
    pub ttps: TtpConfig,
    pub seed_knowledge: Vec<SeedKnowledgeConfig>,
    /// TTP ID to execute (from the armory).
    pub action_id: String,
    /// Target entity ID in the form `ns/<namespace>/pod/<name>`.
    pub target_id: String,
    /// Override the execution system ID (optional).
    pub exec_system_id: Option<String>,
    /// Override the procedure ID (optional).
    pub procedure_id: Option<String>,
    /// TTP parameters as key=value pairs.
    pub args: std::collections::HashMap<String, String>,
}

/// Execute a single TTP atomically and print results with discovered facts.
/// Seeds the target pod into the campaign, runs the full parser + analyzer +
/// rules pipeline, then exits.
pub async fn trigger(cfg: TriggerConfig) -> Result<()> {
    let kubeconfig_path = kubeconfig_path_or_err(cfg.kubeconfig)?;
    let active_kubeconfig = resolve_kubeconfig(kubeconfig_path.clone(), None)?;
    let k8s = Client::from_resolved_kubeconfig(&active_kubeconfig).await?;
    let mut initial_knowledge = build_initial_knowledge(&cfg.seed_knowledge)?;
    initial_knowledge.operator_host_name = local_hostname();
    initial_knowledge.operator_host_ips = local_ips();
    let (armory, user_armory_dir) = load_armory(cfg.armory_dir, &cfg.ttps.disabled)?;
    initial_knowledge.operator_host_binaries = local_tool_binaries(&armory);

    let external_parser: Option<Arc<dyn ExternalParser>> =
        user_armory_dir.as_deref().and_then(|ttps_dir| {
            let parsers_dir = ttps_dir.parent().unwrap_or(ttps_dir).join("parsers");
            parsers_dir
                .is_dir()
                .then(|| Arc::new(ScriptParserRunner::new(parsers_dir)) as Arc<dyn ExternalParser>)
        });

    let campaign = Arc::new(RwLock::new(Campaign::bootstrap_with_knowledge(
        "Ran",
        initial_knowledge,
    )));

    let k8s_client_registry = build_k8s_client_registry(&kubeconfig_path).await;
    let (c2_handle, c2_events, c2_manager) =
        C2Manager::new_with_limits(C2_RUNTIME_LIMITS, Some(k8s), k8s_client_registry);
    let campaign_events = CampaignEventBus::new(256);

    // Subscribe before spawning the processor so no events are dropped.
    let mut event_rx = campaign_events.subscribe();

    tokio::spawn(c2_manager.run());
    spawn_c2_event_processor_with_external_parser(
        campaign.clone(),
        c2_events,
        campaign_events,
        external_parser,
    );

    // Parse target ID and validate format.
    let (pod_namespace, pod_name) = parse_pod_target_id(&cfg.target_id)?;

    // Seed the target pod with a direct kubectl-exec channel from the C2 server.
    let pod_id = {
        let mut c = campaign
            .write()
            .map_err(|_| anyhow::anyhow!("campaign lock poisoned"))?;
        c.seed_pod_for_trigger(&pod_name, &pod_namespace)
    };

    info!(
        action_id = %cfg.action_id,
        target_id = %pod_id,
        kubeconfig = %kubeconfig_path.display(),
        armory_ttps = armory.ttps().len(),
        "triggering action"
    );

    // Prepare and dispatch the action.
    let exec = {
        let mut c = campaign
            .write()
            .map_err(|_| anyhow::anyhow!("campaign lock poisoned"))?;
        let exec = c
            .prepare_action(
                ExecuteActionRequest {
                    participant: None,
                    action_id: cfg.action_id.clone(),
                    target_id: pod_id.0.clone(),
                    exec_system_id: cfg.exec_system_id,
                    auth_identity_id: None,
                    procedure_id: cfg.procedure_id,
                    args: cfg.args,
                    execution_timeout_seconds: None,
                    reasoning: Some("cli trigger".to_string()),
                },
                &armory,
            )
            .map_err(|e| anyhow::anyhow!("{:?}", e))?;
        c.add_open_step(exec.clone());
        exec
    };

    let cmd_id = exec.id.clone();
    let grounded_command = exec.procedure.command.clone();
    let timeout_seconds = exec.execution_timeout_seconds.max(1);

    println!("Triggering {} on {}", cfg.action_id, pod_id);
    println!("Command: {}", grounded_command);

    c2_handle
        .send(exec)
        .await
        .map_err(|e| anyhow::anyhow!("failed to dispatch action: {}", e))?;

    // Phase 1: wait for the command's configured execution deadline.
    // Leave a small delivery grace after the backend deadline so its timeout
    // result can reach the event bus instead of racing this outer waiter.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_seconds + 5);
    let result = loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            anyhow::bail!("timed out waiting for action result after {timeout_seconds}s");
        }
        match tokio::time::timeout(remaining, event_rx.recv()).await {
            Ok(Ok(CampaignEvent::TtpExecuted {
                cmd_id: eid,
                results,
                success,
                fail_reason,
                ..
            })) if eid == cmd_id => {
                break TtpResult {
                    results,
                    success,
                    fail_reason,
                };
            }
            Ok(Ok(_)) => continue,
            Ok(Err(_)) | Err(_) => {
                anyhow::bail!("timed out waiting for action result after {timeout_seconds}s");
            }
        }
    };

    // Phase 2: collect FactsChanged events for a short window. The processor
    // publishes them synchronously right after TtpExecuted, so 500ms is ample.
    let mut new_entities: Vec<EntitySummary> = Vec::new();
    let mut new_relations: Vec<RelationSummary> = Vec::new();
    let facts_deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    loop {
        let remaining = facts_deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, event_rx.recv()).await {
            Ok(Ok(CampaignEvent::FactsChanged {
                cmd_id: eid,
                new_entities: ne,
                new_relations: nr,
            })) if eid == cmd_id => {
                new_entities.extend(ne);
                new_relations.extend(nr);
            }
            Ok(Ok(_)) => continue,
            Ok(Err(_)) | Err(_) => break,
        }
    }

    println!("\n--- Output ---");
    if result.results.is_empty() {
        println!("(no output)");
    } else {
        for line in &result.results {
            println!("{}", line);
        }
    }

    println!("\n--- Facts ---");
    // Filter out the seeded pod itself — it was already known.
    let entity_facts: Vec<_> = new_entities.iter().filter(|e| e.id != pod_id).collect();
    println!("Entities ({}):", entity_facts.len());
    for e in &entity_facts {
        let verb = match e.outcome {
            campaign::FactOutcome::Observed => "discovered",
            campaign::FactOutcome::Created => "created",
            campaign::FactOutcome::Updated => "updated",
        };
        println!("  {verb} [{}] {}", e.kind, e.id);
    }
    println!("Relations ({}):", new_relations.len());
    for r in &new_relations {
        println!("  {} --{}--> {}", r.source_id, r.name, r.target_id);
    }

    if result.success {
        println!("\n✓ Success");
    } else {
        println!("\n✗ Failed: {}", result.fail_reason);
        std::process::exit(1);
    }

    Ok(())
}

struct TtpResult {
    results: Vec<String>,
    success: bool,
    fail_reason: String,
}

/// Parse `ns/<namespace>/pod/<name>` into `(namespace, name)`.
fn parse_pod_target_id(target_id: &str) -> Result<(String, String)> {
    let parts: Vec<&str> = target_id.split('/').collect();
    if parts.len() == 4
        && parts[0] == "ns"
        && !parts[1].is_empty()
        && parts[2] == "pod"
        && !parts[3].is_empty()
    {
        return Ok((parts[1].to_string(), parts[3].to_string()));
    }
    anyhow::bail!(
        "invalid target format '{}'; expected ns/<namespace>/pod/<name>",
        target_id
    )
}

fn require_ready_initial_access_pod<'a>(
    candidates: &'a [k8s::RunningPod],
    target_id: &str,
) -> Result<&'a k8s::RunningPod, ExecuteActionError> {
    let candidate = candidates
        .iter()
        .find(|pod| pod.id == target_id)
        .ok_or_else(|| {
            ExecuteActionError::NotFound(format!(
                "live initial-access Pod '{}' was not found",
                target_id
            ))
        })?;
    if candidate.ready != Some(true) {
        return Err(ExecuteActionError::InvalidInput(format!(
            "live initial-access Pod '{}' is not ready",
            target_id
        )));
    }
    Ok(candidate)
}

#[cfg(test)]
mod initial_access_target_tests {
    use super::*;

    fn candidate(id: &str, ready: Option<bool>) -> k8s::RunningPod {
        k8s::RunningPod {
            id: id.to_string(),
            name: id.rsplit('/').next().unwrap_or_default().to_string(),
            namespace: Some("default".to_string()),
            phase: Some("Running".to_string()),
            ready,
            state_reason: None,
        }
    }

    #[test]
    fn selects_only_exact_ready_initial_access_candidate() {
        let pods = vec![
            candidate("ns/default/pod/not-ready", Some(false)),
            candidate("ns/default/pod/target", Some(true)),
        ];
        assert_eq!(
            require_ready_initial_access_pod(&pods, "ns/default/pod/target")
                .expect("exact ready Pod")
                .name,
            "target"
        );
        assert!(matches!(
            require_ready_initial_access_pod(&pods, "ns/default/pod/not-ready"),
            Err(ExecuteActionError::InvalidInput(_))
        ));
        assert!(matches!(
            require_ready_initial_access_pod(&pods, "ns/default/pod/missing"),
            Err(ExecuteActionError::NotFound(_))
        ));
    }

    #[test]
    fn rejects_non_pod_and_extra_path_target_ids() {
        assert!(parse_pod_target_id("k8s/cluster/demo").is_err());
        assert!(parse_pod_target_id("ns/default/pod/target/extra").is_err());
    }
}

/// Publish a `ttp-dispatched` SSE event the moment an action is enqueued, so the
/// UI can show it as in-progress before the completing `ttp-executed` arrives.
/// Field names mirror the `ttp-executed` payload so the frontend handlers stay
/// symmetric.
fn publish_ttp_dispatched(bus: &api::SseEventBus, exec: &c2::ExecTtp) {
    let differs = !exec.exec_system_id.is_empty() && exec.exec_system_id != exec.target_id;
    bus.publish(api::TtpDispatchedSseData {
        participant: exec.participant.clone(),
        is_cleanup: exec.is_cleanup,
        id: exec.id.clone(),
        cmd_id: exec.id.clone(),
        ttp: exec.ttp.clone(),
        args: exec.args.clone(),
        target_id: exec.target_id.clone(),
        exec_system_id: if differs {
            exec.exec_system_id.clone()
        } else {
            String::new()
        },
        started_at_ms: exec.started_at_ms as i64,
    });
}

async fn bridge_campaign_events_to_sse(
    mut campaign_rx: broadcast::Receiver<CampaignEvent>,
    bus: api::SseEventBus,
) {
    loop {
        match campaign_rx.recv().await {
            Ok(CampaignEvent::TtpOutput {
                cmd_id,
                sequence,
                stdout,
                stderr,
                stdout_bytes,
                stderr_bytes,
            }) => {
                bus.publish(api::TtpOutputSseData {
                    cmd_id,
                    sequence: sequence as i64,
                    stdout,
                    stderr,
                    stdout_bytes: stdout_bytes as i64,
                    stderr_bytes: stderr_bytes as i64,
                });
            }
            Ok(CampaignEvent::TtpExecuted {
                participant,
                started_at_ms,
                is_cleanup,
                cmd_id,
                action_id,
                target_id,
                exec_system_id,
                ttp,
                args,
                success,
                partial,
                fail_reason,
                results,
                exit_code,
            }) => {
                let payload = ttp_executed_sse_event(
                    &cmd_id,
                    &action_id,
                    &target_id,
                    &exec_system_id,
                    &ttp,
                    &args,
                    success,
                    partial,
                    &fail_reason,
                    &results,
                    exit_code,
                    participant,
                    started_at_ms,
                    is_cleanup,
                );
                bus.publish(payload);
            }
            Ok(CampaignEvent::FactsChanged {
                cmd_id,
                new_entities,
                new_relations,
            }) => {
                bus.publish(api::FactsChangedSseData {
                    cmd_id,
                    new_entities,
                    new_relations,
                });
            }
            Ok(CampaignEvent::EntityDisplayNameChanged {
                entity_id,
                display_name,
            }) => {
                bus.publish(api::EntityDisplayNameChangedSseData {
                    entity_id,
                    display_name,
                });
            }
            Ok(CampaignEvent::EntityMerged { from, into, kind }) => {
                bus.publish(entity_merged_sse_event(&from, &into, &kind));
            }
            Ok(CampaignEvent::SessionStateChanged {
                backend_id,
                entity_id,
                entity_name,
                state,
            }) => {
                let state = match state {
                    campaign::runtime::SessionLifecycle::Lost => "lost",
                    campaign::runtime::SessionLifecycle::Reestablished => "reestablished",
                };
                bus.publish(api::SessionChangedSseData {
                    backend_id,
                    entity_id,
                    entity_name,
                    state: state.to_string(),
                });
            }
            Ok(CampaignEvent::ParseAudited { audits, .. }) => {
                bus.publish(api::ParseAuditedSseData {
                    audits: audits.into_iter().map(Into::into).collect(),
                });
            }
            Ok(CampaignEvent::Reset) => {
                bus.publish(api::ResetCampaignSseData {});
            }
            Ok(CampaignEvent::PlanStepDispatched {
                plan_id,
                step_id,
                exec_count,
            }) => {
                bus.publish(api::PlanStepDispatchedSseData {
                    plan_id,
                    step_id,
                    exec_count: exec_count as i64,
                });
            }
            Ok(CampaignEvent::PlanStepCompleted {
                plan_id,
                step_id,
                success,
            }) => {
                bus.publish(api::PlanStepCompletedSseData {
                    plan_id,
                    step_id,
                    success,
                });
            }
            Ok(CampaignEvent::PlanStepSkipped {
                plan_id,
                step_id,
                reason,
            }) => {
                bus.publish(api::PlanStepSkippedSseData {
                    plan_id,
                    step_id,
                    reason,
                });
            }
            Ok(CampaignEvent::PlanStepFailed {
                plan_id,
                step_id,
                reason,
            }) => {
                bus.publish(api::PlanStepFailedSseData {
                    plan_id,
                    step_id,
                    reason,
                });
            }
            Ok(CampaignEvent::PlanComplete { plan_id }) => {
                bus.publish(api::PlanCompleteSseData { plan_id });
            }
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                error!(
                    skipped,
                    "campaign SSE bridge lagged behind campaign event bus"
                );
            }
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn ttp_executed_sse_event(
    cmd_id: &str,
    action_id: &str,
    target_id: &str,
    exec_system_id: &str,
    ttp: &armory::Ttp,
    args: &std::collections::HashMap<String, String>,
    success: bool,
    partial: bool,
    fail_reason: &str,
    results: &[String],
    exit_code: i32,
    participant: Option<ran_domain::Participant>,
    started_at_ms: u64,
    is_cleanup: bool,
) -> api::TtpExecutedSseData {
    api::TtpExecutedSseData {
        participant,
        started_at_ms: started_at_ms as i64,
        is_cleanup,
        id: cmd_id.to_string(),
        cmd_id: cmd_id.to_string(),
        action_id: action_id.to_string(),
        ttp: ttp.clone(),
        args: args.clone(),
        target_id: target_id.to_string(),
        exec_system_id: exec_system_id.to_string(),
        success,
        partial,
        fail_reason: fail_reason.to_string(),
        results: results.to_vec(),
        exit_code: exit_code as i64,
    }
}

fn entity_merged_sse_event(from: &str, into: &str, kind: &str) -> api::EntityMergedSseData {
    api::EntityMergedSseData {
        from: from.to_string(),
        into: into.to_string(),
        kind: kind.to_string(),
    }
}

#[cfg(test)]
mod campaign_sse_tests {
    use super::*;

    #[test]
    fn ttp_executed_uses_correlatable_camel_case_payload() {
        let payload = ttp_executed_sse_event(
            "cmd-123",
            "list-pods",
            "ns/default",
            "ns/default/pod/operator",
            &armory::Ttp {
                name: "List Pods".to_string(),
                ..armory::Ttp::new("list-pods", "List Pods", "Discovery")
            },
            &std::collections::HashMap::from([("NS".to_string(), "default".to_string())]),
            true,
            false,
            "",
            &["pod-a".to_string()],
            0,
            Some(ran_domain::Participant {
                name: None,
                id: "agent-123".into(),
                kind: ran_domain::ParticipantKind::Agent,
            }),
            1234,
            false,
        );
        let payload = api::serialize_sse_event(&payload).unwrap();

        let event = serde_json::from_str::<serde_json::Value>(&payload).unwrap();
        assert_eq!(event["type"], "ttp-executed");
        assert_eq!(event["data"]["id"], "cmd-123");
        assert_eq!(event["data"]["cmdId"], "cmd-123");
        assert_eq!(event["data"]["actionId"], "list-pods");
        assert_eq!(event["data"]["ttp"]["id"], "list-pods");
        assert_eq!(event["data"]["args"]["NS"], "default");
        assert_eq!(event["data"]["targetId"], "ns/default");
        assert_eq!(event["data"]["execSystemId"], "ns/default/pod/operator");
        assert_eq!(event["data"]["success"], true);
        assert_eq!(event["data"]["partial"], false);
        assert_eq!(event["data"]["results"], serde_json::json!(["pod-a"]));
        assert_eq!(event["data"]["exitCode"], 0);
        assert_eq!(event["data"]["participant"]["id"], "agent-123");
        assert_eq!(event["data"]["startedAtMs"], 1234);
        assert_eq!(event["data"]["isCleanup"], false);
    }

    #[tokio::test]
    async fn bridged_campaign_events_reach_the_events_stream() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let initial = campaign::InitialKnowledge::default();
        let campaign = Arc::new(RwLock::new(Campaign::bootstrap_with_knowledge(
            "Test",
            initial.clone(),
        )));
        let (c2, _events_rx, manager) = C2Manager::new(32, None, std::collections::HashMap::new());
        let manager = tokio::spawn(manager.run());
        let events = CampaignEventBus::new(32);
        let state = AppState::new(
            None,
            campaign,
            c2,
            armory::Armory::from_ttps(Vec::new()),
            Default::default(),
            Default::default(),
            Default::default(),
            None,
            false,
            false,
            "Test".into(),
            initial,
            events.clone(),
            "plans".into(),
            kubetier::Catalog::embedded(),
        );
        let bridge = tokio::spawn(bridge_campaign_events_to_sse(
            events.subscribe(),
            state.sse_events.clone(),
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/events", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, api::router_with_sse(state))
                .await
                .unwrap()
        });
        let mut response = reqwest::get(url).await.unwrap().error_for_status().unwrap();

        let _ = events.publish(CampaignEvent::PlanComplete {
            plan_id: "bridged".into(),
        });
        let event = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            let mut buffer = String::new();
            loop {
                while let Some(end) = buffer.find("\n\n") {
                    let frame: String = buffer.drain(..end + 2).collect();
                    let Some(data) = frame.lines().find_map(|l| l.strip_prefix("data: ")) else {
                        continue;
                    };
                    let event: serde_json::Value = serde_json::from_str(data).unwrap();
                    if event["type"] == "plan-complete" {
                        return event;
                    }
                }
                let chunk = response.chunk().await.unwrap().expect("open SSE stream");
                buffer.push_str(std::str::from_utf8(&chunk).unwrap());
            }
        })
        .await
        .expect("plan-complete arrived");
        assert_eq!(event["data"]["planId"], "bridged");

        server.abort();
        bridge.abort();
        manager.abort();
    }

    #[test]
    fn display_name_change_uses_the_public_sse_envelope() {
        let event = api::EntityDisplayNameChangedSseData {
            entity_id: "cluster/demo".into(),
            display_name: "Demo".into(),
        };
        let payload = api::serialize_sse_event(&event).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&payload).unwrap(),
            serde_json::json!({
                "type": "entity-display-name-changed",
                "data": {"entityId": "cluster/demo", "displayName": "Demo"}
            })
        );
    }

    #[test]
    fn entity_merge_uses_the_public_sse_envelope() {
        let payload = entity_merged_sse_event(
            "system/agent-worker-4vnbf",
            "ns/agent-system/pod/agent-worker-4vnbf",
            "Pod",
        );
        let payload = api::serialize_sse_event(&payload).unwrap();

        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&payload).unwrap(),
            serde_json::json!({
                "type": "entity-merged",
                "data": {
                    "from": "system/agent-worker-4vnbf",
                    "into": "ns/agent-system/pod/agent-worker-4vnbf",
                    "kind": "Pod",
                },
            })
        );
    }
}

#[cfg(test)]
mod operator_host_probe_tests {
    use super::*;
    use armory::{Procedure, Ttp};

    #[test]
    fn which_finds_a_tool_on_path_and_reports_a_missing_one() {
        // `sh` is present on every platform this runs on; the second name
        // cannot plausibly exist.
        assert!(which("sh").is_some(), "sh should be on PATH");
        assert!(which("ran-definitely-not-a-real-binary").is_none());
    }

    #[test]
    fn which_rejects_a_path_rather_than_searching_for_it() {
        // A `tool` containing a separator is already a path, and joining it
        // onto every PATH entry would be nonsense.
        assert!(which("/bin/sh").is_none());
    }

    #[test]
    fn tool_probe_is_armory_driven_and_skips_tool_slots() {
        let armory = Armory::from_ttps(vec![
            Ttp {
                procedures: vec![
                    Procedure {
                        tool: Some("sh".to_string()),
                        ..Procedure::new("shell", "sh -c id")
                    },
                    Procedure {
                        tool: Some("ran-definitely-not-a-real-binary".to_string()),
                        ..Procedure::new("missing", "nope")
                    },
                    // A procedure naming a tool *slot*, not a binary.
                    Procedure {
                        tool: Some("http-request".to_string()),
                        ..Procedure::new("http", "")
                    },
                ],
                ..Ttp::new("t1", "T1", "Discovery")
            },
            Ttp {
                tool_slot: Some("http-request".to_string()),
                ..Ttp::new("curl", "Curl", "Discovery")
            },
        ]);

        let binaries = local_tool_binaries(&armory);

        assert!(matches!(
            binaries.get("sh"),
            Some(BinaryPresence::Present(_))
        ));
        // Probed and missing is Absent, not merely unrecorded.
        assert_eq!(
            binaries.get("ran-definitely-not-a-real-binary"),
            Some(&BinaryPresence::Absent)
        );
        // The abstract slot name is never probed as a binary.
        assert!(!binaries.contains_key("http-request"));
    }

    #[test]
    fn configured_kubeconfig_path_becomes_the_local_read_default() {
        let armory_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../armory/TTPs");
        let mut armory = Armory::load_from_dir(armory_dir).expect("repository armory should load");

        configure_local_kubeconfig_default(&mut armory, Path::new("/tmp/ran-config"));

        let path = armory
            .get_ttp("read-local-kubeconfig")
            .and_then(|ttp| ttp.params.iter().find(|param| param.name == "PATH"))
            .expect("local kubeconfig PATH parameter");
        assert_eq!(path.default, "/tmp/ran-config");
    }

    #[test]
    fn local_ips_excludes_loopback_and_link_local() {
        // Cannot assert a specific address (CI networking varies), but the
        // filtering contract holds whatever the interfaces are.
        for ip in local_ips() {
            assert!(!ip.is_loopback(), "{ip} is loopback");
            assert!(!is_link_local(&ip), "{ip} is link-local");
        }
    }

    #[test]
    fn link_local_detection_covers_both_families() {
        assert!(is_link_local(&"169.254.1.1".parse().unwrap()));
        assert!(is_link_local(&"fe80::1".parse().unwrap()));
        assert!(!is_link_local(&"192.168.1.23".parse().unwrap()));
        assert!(!is_link_local(&"10.0.0.1".parse().unwrap()));
        assert!(!is_link_local(&"2001:db8::1".parse().unwrap()));
    }
}
