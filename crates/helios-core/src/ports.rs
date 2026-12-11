use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::model::{
    AppSettings, ContainerId, ContainerProfile, Space, SpaceId, SplitNode, Tab, TabId, ViewportRect,
};

/// Result of evaluating a network request against Helios Shield.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShieldDecision {
    Allow {
        sanitized_url: Option<String>,
    },
    Block {
        matched_rule: Option<String>,
        redirect_data_url: Option<String>,
    },
}

/// Real-time shield statistics exposed to the UI.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShieldStats {
    pub ads_blocked: u64,
    pub trackers_blocked: u64,
}

/// Cosmetic element-hiding CSS and early-execution scriptlets extracted by `helios-shield`
/// and delivered to `apps/helios-helper` via IPC.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CosmeticPayload {
    pub css_rules: String,
    pub injected_script: String,
    pub generichide: bool,
}

/// Persisted Shield allowlist rule scoped to a domain and optional container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShieldRule {
    pub container_id: Option<ContainerId>,
    pub domain: String,
    pub allowlisted: bool,
}

/// History record persisted in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub container_id: ContainerId,
    pub visited_at_unix_ms: i64,
}

/// Full-text search match returned by SQLite FTS5 for the Command Palette.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryHit {
    pub url: String,
    pub title: String,
    pub container_id: ContainerId,
    pub visit_count: u64,
}

/// Full session state restored at application startup.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub spaces: Vec<Space>,
    pub containers: Vec<ContainerProfile>,
    pub tabs: Vec<Tab>,
    pub split_layouts: Vec<(SpaceId, SplitNode)>,
    pub shield_rules: Vec<ShieldRule>,
    pub settings: AppSettings,
}

/// Port implemented by `crates/helios-cef` to control CEF browsers and contexts.
pub trait BrowserEngine: Send + Sync {
    fn ensure_container(&self, profile: &ContainerProfile) -> Result<(), CoreError>;
    fn destroy_container(&self, container_id: ContainerId) -> Result<(), CoreError>;
    fn create_tab(&self, tab: &Tab, viewport: ViewportRect) -> Result<(), CoreError>;
    fn close_tab(&self, tab_id: TabId) -> Result<(), CoreError>;
    fn navigate(&self, tab_id: TabId, url: &str) -> Result<(), CoreError>;
    fn go_back(&self, tab_id: TabId) -> Result<(), CoreError>;
    fn go_forward(&self, tab_id: TabId) -> Result<(), CoreError>;
    fn reload(&self, tab_id: TabId, ignore_cache: bool) -> Result<(), CoreError>;
    fn sync_viewports(&self, viewports: &[(TabId, ViewportRect)]) -> Result<(), CoreError>;
    fn open_devtools(&self, tab_id: TabId) -> Result<(), CoreError>;
    fn do_message_loop_work(&self);
}

/// Port implemented by `crates/helios-storage` backed by SQLite WAL + FTS5.
pub trait StoragePort: Send + Sync {
    fn load_session(&self) -> Result<SessionSnapshot, CoreError>;
    fn save_space(&self, space: &Space) -> Result<(), CoreError>;
    fn save_container(&self, container: &ContainerProfile) -> Result<(), CoreError>;
    fn delete_container(&self, container_id: ContainerId) -> Result<(), CoreError>;
    fn save_tab(&self, tab: &Tab) -> Result<(), CoreError>;
    fn delete_tab(&self, tab_id: TabId) -> Result<(), CoreError>;
    fn record_history(&self, entry: &HistoryEntry) -> Result<(), CoreError>;
    fn search_history(&self, query: &str, limit: usize) -> Result<Vec<HistoryHit>, CoreError>;
    fn save_shield_rule(&self, rule: &ShieldRule) -> Result<(), CoreError>;
    fn save_split_layout(&self, space_id: SpaceId, layout: &SplitNode) -> Result<(), CoreError>;
    fn save_settings(&self, settings: &AppSettings) -> Result<(), CoreError>;
}

/// Port implemented by `crates/helios-shield` backed by `adblock-rust` + `ArcSwap`.
pub trait ShieldPort: Send + Sync {
    fn evaluate_request(
        &self,
        url: &str,
        source_url: &str,
        resource_type: &str,
        container_id: ContainerId,
    ) -> ShieldDecision;

    fn set_site_allowlisted(
        &self,
        container_id: Option<ContainerId>,
        domain: &str,
        allowlisted: bool,
    ) -> Result<(), CoreError>;

    fn stats(&self) -> ShieldStats;
}
