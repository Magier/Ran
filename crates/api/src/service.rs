use crate::{ApiError, GetArmoryParams, GetRunningPodsParams, K8sResource, UiConfig};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AttackFlowProfile {
    #[default]
    Detection,
    RedactedCommands,
}

#[async_trait::async_trait]
pub trait ApiService: Clone + Send + Sync + 'static {
    fn participant_store(&self) -> crate::participant::Participants;
    fn sse_events(&self) -> &crate::SseEventBus;
    fn viewer_presence(&self) -> crate::viewers::ViewerPresence;

    async fn get_running_pods(
        &self,
        params: GetRunningPodsParams,
    ) -> Result<Vec<K8sResource>, ApiError>;

    async fn get_armory(&self, params: GetArmoryParams) -> Result<Vec<armory::Ttp>, ApiError>;

    async fn execute_action(
        &self,
        cmd: campaign::ExecuteActionRequest,
    ) -> Result<campaign::ExecuteActionResult, ApiError>;

    fn set_entity_display_name(&self, entity_id: &str, display_name: &str) -> Result<(), ApiError>;

    async fn get_campaign(&self) -> Result<campaign::Campaign, ApiError> {
        self.with_campaign(Clone::clone)
    }

    /// Read a consistent view under the campaign lock. Return owned data and keep the callback brief.
    /// Avoid calling service methods that reacquire the campaign lock from the callback:
    /// even a nested read can deadlock when a writer is queued.
    fn with_campaign<T>(&self, read: impl FnOnce(&campaign::Campaign) -> T) -> Result<T, ApiError>;

    /// Safe startup-time configuration used by the web UI.
    fn ui_config(&self) -> UiConfig;

    /// The live scoring profile (combination mode + per-consideration config)
    /// for action selection.
    fn scoring_profile(&self) -> utility_ai::Profile;

    /// Replace the live scoring profile (runtime tuning).
    fn set_scoring_profile(&self, profile: utility_ai::Profile);

    /// Persist the live scoring profile to its sidecar file so it survives
    /// restarts.
    fn save_scoring_profile(&self) -> Result<(), String>;

    /// Revert the live scoring profile to the configured base and drop any
    /// persisted overrides. Returns the resulting profile.
    fn reset_scoring_profile(&self) -> utility_ai::Profile;

    /// Fit a scoring profile from the operator decisions captured so far.
    /// `None` when nothing has been captured yet.
    fn calibrate_scoring(&self) -> Option<utility_ai::Calibration>;

    /// Whether utility-AI recommendations and scoring are enabled.
    fn scoring_enabled(&self) -> bool;

    /// Whether the frontend scoring-tuning UI is enabled (feature flag).
    fn scoring_tuning_enabled(&self) -> bool;

    /// Offline KubeTier catalog loaded at process startup.
    fn kubetier_catalog(&self) -> kubetier::Catalog;

    async fn reset_campaign(&self) -> Result<(), ApiError>;

    async fn execute_plan(
        &self,
        plan_yaml: String,
        participant: Option<ran_domain::Participant>,
    ) -> Result<String, ApiError>;

    async fn get_plan_status(&self, plan_id: &str) -> Result<serde_json::Value, ApiError>;

    async fn export_attack_flow(
        &self,
        profile: AttackFlowProfile,
    ) -> Result<Option<serde_json::Value>, ApiError>;

    async fn export_plan(
        &self,
        include_failed: bool,
        name: Option<String>,
        description: Option<String>,
    ) -> Result<String, ApiError>;

    /// List pre-defined plans available in the configured plans directory.
    async fn list_plans(&self) -> Result<Vec<serde_json::Value>, ApiError>;

    /// Load a plan by file name from the plans directory and start executing it.
    /// Returns the started plan's id.
    async fn load_plan(
        &self,
        filename: String,
        participant: Option<ran_domain::Participant>,
    ) -> Result<String, ApiError>;
}
