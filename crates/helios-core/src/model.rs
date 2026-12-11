use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;

macro_rules! define_id {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            #[must_use]
            pub fn new() -> Self {
                Self(Uuid::new_v4())
            }

            #[must_use]
            pub const fn from_uuid(uuid: Uuid) -> Self {
                Self(uuid)
            }

            #[must_use]
            pub const fn as_uuid(&self) -> Uuid {
                self.0
            }

            #[must_use]
            pub fn as_uuid_string(&self) -> String {
                self.0.to_string()
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

define_id!(SpaceId);
define_id!(ContainerId);
define_id!(TabId);
define_id!(PaneId);
define_id!(WindowId);

/// Default search engine used by the address bar and Helios Sky Home capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SearchEngine {
    #[default]
    DuckDuckGo,
    BraveSearch,
    Google,
    Startpage,
}

impl SearchEngine {
    pub const ALL: [Self; 4] = [
        Self::DuckDuckGo,
        Self::BraveSearch,
        Self::Google,
        Self::Startpage,
    ];

    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "DuckDuckGo",
            Self::BraveSearch => "Brave Search",
            Self::Google => "Google",
            Self::Startpage => "Startpage",
        }
    }

    #[must_use]
    pub fn build_search_url(self, encoded_query: &str) -> String {
        match self {
            Self::DuckDuckGo => format!("https://duckduckgo.com/?q={encoded_query}"),
            Self::BraveSearch => format!("https://search.brave.com/search?q={encoded_query}"),
            Self::Google => format!("https://www.google.com/search?q={encoded_query}"),
            Self::Startpage => format!("https://www.startpage.com/do/search?query={encoded_query}"),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_suspend_secs() -> u32 {
    60
}

fn default_js_heap() -> u32 {
    96
}

fn default_glass_opacity() -> f32 {
    0.72
}

fn default_zoom_percent() -> u32 {
    100
}

/// A dynamically ranked or user-pinned Quick Access shortcut persisted in SQLite (`site_visits`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickAccessSite {
    pub domain: String,
    pub url: String,
    pub title: String,
    pub visit_count: u64,
    pub last_visited_unix_ms: i64,
    pub pinned: bool,
}

/// Bookmark persisted per profile in SQLite (`bookmarks`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookmarkItem {
    pub id: String,
    pub profile_id: ContainerId,
    pub title: String,
    pub url: String,
    pub folder: String,
    pub created_at_unix_ms: i64,
}

/// Account metadata imported from Chrome/Edge/Brave (`saved_accounts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedAccount {
    pub profile_id: ContainerId,
    pub origin_url: String,
    pub username: String,
    pub browser_source: String,
}

/// What categories the user chose to import from Chrome/Edge/Brave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSelection {
    pub bookmarks: bool,
    pub history: bool,
    pub accounts: bool,
}

impl Default for ImportSelection {
    fn default() -> Self {
        Self {
            bookmarks: true,
            history: true,
            accounts: true,
        }
    }
}

/// Detected external browser installation available for one-click import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedBrowser {
    pub id: String,
    pub display_name: String,
    pub profile_dir: String,
}

/// Result summary returned after importing data from an external browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSummary {
    pub browser_name: String,
    pub bookmarks_imported: usize,
    pub history_imported: usize,
    pub accounts_imported: usize,
}

/// Download status for the internal Downloads manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadStatus {
    InProgress,
    Completed,
    Cancelled,
    Failed,
}

/// Download record persisted in SQLite (`downloads`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadRecord {
    pub id: String,
    pub filename: String,
    pub url: String,
    pub target_path: String,
    pub size_bytes: u64,
    pub status: DownloadStatus,
    pub started_at_unix_ms: i64,
}

/// User-configurable browser settings persisted in SQLite (`app_settings`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub search_engine: SearchEngine,
    /// Legacy minute field preserved for backwards-compatible deserialization.
    #[serde(default)]
    pub suspend_timeout_minutes: u32,
    /// Aggressive background tab suspension timeout in seconds (`30`, `60`, `300`, or `0` = Never).
    #[serde(default = "default_suspend_secs")]
    pub suspend_timeout_seconds: u32,
    #[serde(default = "default_js_heap")]
    pub max_js_heap_mb: u32,
    #[serde(default = "default_true")]
    pub shield_enabled_global: bool,
    #[serde(default)]
    pub shield_mode: ShieldMode,
    /// Protects live streaming manifests/segments (`.m3u8`, `.mpd`, `.ts`, `.m4s`, live WebSockets).
    #[serde(default = "default_true")]
    pub stream_safe_mode: bool,
    #[serde(default = "default_true")]
    pub shield_strip_tracking_params: bool,
    /// Blocks third-party cookies across non-first-party origins.
    #[serde(default = "default_true")]
    pub block_third_party_cookies: bool,
    /// Sends `DNT: 1` and `Sec-GPC: 1` privacy headers.
    #[serde(default = "default_true")]
    pub send_dnt_gpc: bool,
    /// Clears ephemeral browsing data automatically when Helios exits.
    #[serde(default)]
    pub clear_data_on_exit: bool,
    /// Optional lightweight cards displayed on `helios://home`.
    #[serde(default)]
    pub show_home_widgets: bool,
    /// Global UI text/zoom scale in percent (`90`..=`150`).
    #[serde(default = "default_zoom_percent")]
    pub ui_zoom_percent: u32,
    /// Increases border and surface contrast on white cards for accessibility.
    #[serde(default)]
    pub high_contrast_cards: bool,
    /// Disables ambient sky drift animation for reduced motion accessibility.
    #[serde(default)]
    pub reduce_motion: bool,
    /// Enables full keyboard shortcut & focus ring navigation.
    #[serde(default = "default_true")]
    pub keyboard_navigation: bool,
    /// Default download directory path (empty = OS Downloads folder).
    #[serde(default)]
    pub download_dir: String,
    /// Prompt before saving each download.
    #[serde(default)]
    pub ask_download_location: bool,
    /// Global domain allowlist editable from Settings.
    #[serde(default)]
    pub allowlisted_domains: Vec<String>,
    /// Translucent glass alpha in `[0.35, 0.95]`.
    #[serde(default = "default_glass_opacity")]
    pub glass_opacity: f32,
    /// Multi-window synchronizer toggle inside Espacios (off by default).
    #[serde(default)]
    pub sync_windows_enabled: bool,
    /// Optional local HTTP/JSON automation server on `127.0.0.1` (off by default).
    #[serde(default)]
    pub local_api_enabled: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            search_engine: SearchEngine::DuckDuckGo,
            suspend_timeout_minutes: 1,
            suspend_timeout_seconds: 60,
            max_js_heap_mb: 96,
            shield_enabled_global: true,
            shield_mode: ShieldMode::Standard,
            stream_safe_mode: true,
            shield_strip_tracking_params: true,
            block_third_party_cookies: true,
            send_dnt_gpc: true,
            clear_data_on_exit: false,
            show_home_widgets: false,
            ui_zoom_percent: 100,
            high_contrast_cards: false,
            reduce_motion: false,
            keyboard_navigation: true,
            download_dir: String::new(),
            ask_download_location: false,
            allowlisted_domains: Vec::new(),
            glass_opacity: 0.72,
            sync_windows_enabled: false,
            local_api_enabled: false,
        }
    }
}

/// Environment fingerprint template selectable per Space / Profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FingerprintTemplate {
    #[default]
    Native,
    Windows,
    MacOs,
    Linux,
}

impl FingerprintTemplate {
    pub const ALL: [Self; 4] = [Self::Native, Self::Windows, Self::MacOs, Self::Linux];

    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Native => "Nativo",
            Self::Windows => "Windows",
            Self::MacOs => "macOS",
            Self::Linux => "Linux",
        }
    }
}

/// Coherent, deterministic browser fingerprint profile scoped to a single Container / Space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FingerprintProfile {
    pub template: FingerprintTemplate,
    pub user_agent: String,
    pub platform: String,
    pub hardware_concurrency: u8,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub canvas_noise_seed: u64,
    pub webgl_vendor: String,
    pub webgl_renderer: String,
    pub audio_noise_seed: u64,
    pub timezone: String,
}

impl Default for FingerprintProfile {
    fn default() -> Self {
        Self::deterministic(ContainerId::new(), FingerprintTemplate::Native)
    }
}

impl FingerprintProfile {
    /// Derives a coherent, deterministic fingerprint from `container_id` and `template`
    /// so every profile keeps a stable identity without leaking across spaces.
    #[must_use]
    pub fn deterministic(container_id: ContainerId, template: FingerprintTemplate) -> Self {
        let bytes = container_id.0.as_bytes();
        let seed = u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]);
        let audio_seed = u64::from_le_bytes([
            bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
        ]);

        let cores_choices: [u8; 4] = [4, 8, 12, 16];
        let hardware_concurrency = cores_choices[(seed as usize) % cores_choices.len()];
        let vp_choices: [(u32, u32); 3] = [(1440, 900), (1920, 1080), (1512, 982)];
        let (viewport_width, viewport_height) = vp_choices[((seed >> 8) as usize) % vp_choices.len()];

        match template {
            FingerprintTemplate::Native => Self {
                template,
                user_agent: String::new(),
                platform: String::from("Native"),
                hardware_concurrency,
                viewport_width,
                viewport_height,
                canvas_noise_seed: seed,
                webgl_vendor: String::from("Native GPU"),
                webgl_renderer: String::from("Native WebGL"),
                audio_noise_seed: audio_seed,
                timezone: String::from("UTC"),
            },
            FingerprintTemplate::Windows => Self {
                template,
                user_agent: String::from(
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36",
                ),
                platform: String::from("Win32"),
                hardware_concurrency,
                viewport_width,
                viewport_height,
                canvas_noise_seed: seed,
                webgl_vendor: String::from("Google Inc. (NVIDIA)"),
                webgl_renderer: String::from("ANGLE (NVIDIA, Direct3D11 vs_5_0 ps_5_0)"),
                audio_noise_seed: audio_seed,
                timezone: String::from("America/New_York"),
            },
            FingerprintTemplate::MacOs => Self {
                template,
                user_agent: String::from(
                    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36",
                ),
                platform: String::from("MacIntel"),
                hardware_concurrency,
                viewport_width,
                viewport_height,
                canvas_noise_seed: seed,
                webgl_vendor: String::from("Google Inc. (Apple)"),
                webgl_renderer: String::from("ANGLE (Apple, Apple M2, OpenGL 4.1)"),
                audio_noise_seed: audio_seed,
                timezone: String::from("America/Los_Angeles"),
            },
            FingerprintTemplate::Linux => Self {
                template,
                user_agent: String::from(
                    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36",
                ),
                platform: String::from("Linux x86_64"),
                hardware_concurrency,
                viewport_width,
                viewport_height,
                canvas_noise_seed: seed,
                webgl_vendor: String::from("Google Inc. (Mesa)"),
                webgl_renderer: String::from("ANGLE (Mesa, Vulkan 1.3)"),
                audio_noise_seed: audio_seed,
                timezone: String::from("Europe/London"),
            },
        }
    }
}

/// Independent proxy / local tunnel configuration per profile (HTTP, SOCKS5, WireGuard/Hysteria2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProxyConfig {
    /// Full proxy URI (e.g. `socks5://127.0.0.1:1080` or `http://user:pass@host:8080`). Empty = direct.
    pub server_uri: String,
}

impl ProxyConfig {
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        !self.server_uri.trim().is_empty()
    }

    #[must_use]
    pub fn cef_proxy_server(&self) -> Option<&str> {
        let trimmed = self.server_uri.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    }
}

/// Result returned by the per-profile Exit-IP verification check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitIpCheckResult {
    pub ip: String,
    pub country: String,
    pub timezone: String,
    pub latency_ms: u32,
    pub via_proxy: bool,
}

/// Event replicated across marked windows when Multi-Window Synchronizer is active.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncEvent {
    Navigate { url: String },
    Scroll { x: i32, y: i32 },
    TextInput { text: String },
}

/// Per-origin hardware & browser permissions managed from the TLS lock popover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SitePermissions {
    pub domain: String,
    pub camera: bool,
    pub microphone: bool,
    pub location: bool,
    pub notifications: bool,
}

impl SitePermissions {
    #[must_use]
    pub fn default_for(domain: impl Into<String>) -> Self {
        Self {
            domain: domain.into(),
            camera: false,
            microphone: false,
            location: false,
            notifications: false,
        }
    }
}

/// Local-only credential stored encrypted with ChaCha20-Poly1305 in `LocalVault`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedCredential {
    pub id: String,
    pub profile_id: ContainerId,
    pub domain: String,
    pub username: String,
    pub password: String,
}

/// Operating mode for Helios Shield on a container or site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ShieldMode {
    Disabled,
    #[default]
    Standard,
    Strict,
}

/// Isolated session profile backed by a dedicated CefRequestContext.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerProfile {
    pub id: ContainerId,
    pub name: String,
    /// Hex RGB accent color (e.g. "#3B82F6") rendered in tab badges and borders.
    pub color: String,
    /// Relative directory name under `<root_cache_path>/containers/` when persistent.
    pub storage_dir: Option<String>,
    /// True when the container lives exclusively in RAM (`cache_path = ""`).
    pub is_ephemeral: bool,
    pub shield_mode: ShieldMode,
    pub user_agent_override: Option<String>,
    /// Deterministic per-profile environment fingerprint.
    #[serde(default)]
    pub fingerprint: FingerprintProfile,
    /// Independent per-profile proxy / local tunnel (`http://`, `socks5://`).
    #[serde(default)]
    pub proxy: ProxyConfig,
}

impl ContainerProfile {
    #[must_use]
    pub fn persistent(name: impl Into<String>, color: impl Into<String>) -> Self {
        let id = ContainerId::new();
        Self {
            id,
            name: name.into(),
            color: color.into(),
            storage_dir: Some(id.as_uuid_string()),
            is_ephemeral: false,
            shield_mode: ShieldMode::Standard,
            user_agent_override: None,
            fingerprint: FingerprintProfile::deterministic(id, FingerprintTemplate::Native),
            proxy: ProxyConfig::default(),
        }
    }

    #[must_use]
    pub fn ephemeral(name: impl Into<String>, color: impl Into<String>) -> Self {
        let id = ContainerId::new();
        Self {
            id,
            name: name.into(),
            color: color.into(),
            storage_dir: None,
            is_ephemeral: true,
            shield_mode: ShieldMode::Strict,
            user_agent_override: None,
            fingerprint: FingerprintProfile::deterministic(id, FingerprintTemplate::Native),
            proxy: ProxyConfig::default(),
        }
    }
}

/// Navigation state of a single tab synchronized from CEF callbacks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavigationState {
    pub url: String,
    pub title: String,
    pub is_loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub is_secure: bool,
}

impl NavigationState {
    #[must_use]
    pub fn new(url: impl Into<String>) -> Self {
        let url_str = url.into();
        let is_secure = url_str.starts_with("https://");
        Self {
            url: url_str,
            title: String::from("New Tab"),
            is_loading: false,
            can_go_back: false,
            can_go_forward: false,
            is_secure,
        }
    }

    pub fn update_url(&mut self, url: impl Into<String>) {
        let url_str = url.into();
        self.is_secure = url_str.starts_with("https://");
        self.url = url_str;
    }
}

/// A browser tab bound to a Space and an isolated ContainerId.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tab {
    pub id: TabId,
    pub space_id: SpaceId,
    pub container_id: ContainerId,
    pub navigation: NavigationState,
    pub is_pinned: bool,
    pub is_suspended: bool,
    pub is_audible: bool,
    pub blocked_count: u64,
}

impl Tab {
    #[must_use]
    pub fn new(space_id: SpaceId, container_id: ContainerId, url: impl Into<String>) -> Self {
        Self {
            id: TabId::new(),
            space_id,
            container_id,
            navigation: NavigationState::new(url),
            is_pinned: false,
            is_suspended: false,
            is_audible: false,
            blocked_count: 0,
        }
    }

    /// Returns true if the tab is eligible for automatic renderer suspension.
    #[must_use]
    pub const fn can_suspend(&self) -> bool {
        !self.is_pinned && !self.is_audible && !self.is_suspended
    }
}

/// Logical workspace grouping tabs, split layout, and a default container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    pub id: SpaceId,
    pub name: String,
    pub icon: String,
    pub accent_color: String,
    pub default_container_id: ContainerId,
    pub sort_order: u32,
}

impl Space {
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        icon: impl Into<String>,
        accent_color: impl Into<String>,
        default_container_id: ContainerId,
        sort_order: u32,
    ) -> Self {
        Self {
            id: SpaceId::new(),
            name: name.into(),
            icon: icon.into(),
            accent_color: accent_color.into(),
            default_container_id,
            sort_order,
        }
    }
}

/// Physical/logical viewport rectangle synchronized to native CEF child views.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ViewportRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub scale_factor: f32,
}

/// Split orientation for multi-pane views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SplitDirection {
    Horizontal,
    Vertical,
}

/// Recursive binary tree representing the split-view layout of a Space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SplitNode {
    Leaf {
        pane_id: PaneId,
        tab_id: Option<TabId>,
    },
    Branch {
        direction: SplitDirection,
        /// Fraction in `[0.1, 0.9]` allocated to `first`.
        ratio: f32,
        first: Box<SplitNode>,
        second: Box<SplitNode>,
    },
}

impl SplitNode {
    pub const MIN_RATIO: f32 = 0.1;
    pub const MAX_RATIO: f32 = 0.9;

    #[must_use]
    pub fn leaf(tab_id: Option<TabId>) -> Self {
        Self::Leaf {
            pane_id: PaneId::new(),
            tab_id,
        }
    }

    #[must_use]
    pub fn leaf_with_id(pane_id: PaneId, tab_id: Option<TabId>) -> Self {
        Self::Leaf { pane_id, tab_id }
    }

    /// Splits the target leaf pane into a branch containing the original pane and a new pane.
    pub fn split_pane(
        &mut self,
        target: PaneId,
        direction: SplitDirection,
        ratio: f32,
        new_tab_id: Option<TabId>,
    ) -> Result<PaneId, CoreError> {
        if !(Self::MIN_RATIO..=Self::MAX_RATIO).contains(&ratio) {
            return Err(CoreError::InvalidSplitRatio(ratio));
        }

        let new_pane_id = PaneId::new();
        if self.split_pane_inner(target, direction, ratio, new_pane_id, new_tab_id) {
            Ok(new_pane_id)
        } else {
            Err(CoreError::PaneNotFound(target))
        }
    }

    fn split_pane_inner(
        &mut self,
        target: PaneId,
        direction: SplitDirection,
        ratio: f32,
        new_pane_id: PaneId,
        new_tab_id: Option<TabId>,
    ) -> bool {
        match self {
            Self::Leaf { pane_id, tab_id } if *pane_id == target => {
                let original = Self::Leaf {
                    pane_id: *pane_id,
                    tab_id: *tab_id,
                };
                let created = Self::Leaf {
                    pane_id: new_pane_id,
                    tab_id: new_tab_id,
                };
                *self = Self::Branch {
                    direction,
                    ratio,
                    first: Box::new(original),
                    second: Box::new(created),
                };
                true
            }
            Self::Leaf { .. } => false,
            Self::Branch { first, second, .. } => {
                first.split_pane_inner(target, direction, ratio, new_pane_id, new_tab_id)
                    || second.split_pane_inner(target, direction, ratio, new_pane_id, new_tab_id)
            }
        }
    }

    /// Removes `target` from the tree, collapsing its parent branch into the sibling.
    /// Returns `Ok(None)` if `target` was the only leaf in the tree.
    pub fn remove_pane(self, target: PaneId) -> Result<Option<Self>, CoreError> {
        match self {
            Self::Leaf { pane_id, .. } if pane_id == target => Ok(None),
            Self::Leaf { .. } => Err(CoreError::PaneNotFound(target)),
            Self::Branch {
                direction,
                ratio,
                first,
                second,
            } => {
                if first.contains_pane(target) {
                    match first.remove_pane(target)? {
                        None => Ok(Some(*second)),
                        Some(new_first) => Ok(Some(Self::Branch {
                            direction,
                            ratio,
                            first: Box::new(new_first),
                            second,
                        })),
                    }
                } else if second.contains_pane(target) {
                    match second.remove_pane(target)? {
                        None => Ok(Some(*first)),
                        Some(new_second) => Ok(Some(Self::Branch {
                            direction,
                            ratio,
                            first,
                            second: Box::new(new_second),
                        })),
                    }
                } else {
                    Err(CoreError::PaneNotFound(target))
                }
            }
        }
    }

    #[must_use]
    pub fn contains_pane(&self, target: PaneId) -> bool {
        match self {
            Self::Leaf { pane_id, .. } => *pane_id == target,
            Self::Branch { first, second, .. } => {
                first.contains_pane(target) || second.contains_pane(target)
            }
        }
    }

    #[must_use]
    pub fn pane_ids(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        self.collect_panes(&mut out);
        out
    }

    /// Returns the first `PaneId` hosting `target_tab`.
    #[must_use]
    pub fn pane_for_tab(&self, target_tab: TabId) -> Option<PaneId> {
        match self {
            Self::Leaf { pane_id, tab_id } if *tab_id == Some(target_tab) => Some(*pane_id),
            Self::Leaf { .. } => None,
            Self::Branch { first, second, .. } => {
                first.pane_for_tab(target_tab).or_else(|| second.pane_for_tab(target_tab))
            }
        }
    }

    /// Returns the first leaf `PaneId` in the layout tree.
    #[must_use]
    pub fn first_pane_id(&self) -> PaneId {
        match self {
            Self::Leaf { pane_id, .. } => *pane_id,
            Self::Branch { first, .. } => first.first_pane_id(),
        }
    }

    /// Updates the split ratio of the root branch (clamped to `[MIN_RATIO, MAX_RATIO]`).
    pub fn set_root_ratio(&mut self, new_ratio: f32) -> Result<(), CoreError> {
        if !(Self::MIN_RATIO..=Self::MAX_RATIO).contains(&new_ratio) {
            return Err(CoreError::InvalidSplitRatio(new_ratio));
        }
        if let Self::Branch { ratio, .. } = self {
            *ratio = new_ratio;
        }
        Ok(())
    }

    /// Assigns `new_tab_id` to `target_pane`.
    pub fn assign_tab(&mut self, target_pane: PaneId, new_tab_id: Option<TabId>) -> bool {
        match self {
            Self::Leaf { pane_id, tab_id } if *pane_id == target_pane => {
                *tab_id = new_tab_id;
                true
            }
            Self::Leaf { .. } => false,
            Self::Branch { first, second, .. } => {
                first.assign_tab(target_pane, new_tab_id)
                    || second.assign_tab(target_pane, new_tab_id)
            }
        }
    }

    /// Returns all currently visible `TabId`s mounted in leaves of this split tree.
    #[must_use]
    pub fn visible_tab_ids(&self) -> Vec<TabId> {
        let mut out = Vec::new();
        self.collect_tabs(&mut out);
        out
    }

    fn collect_tabs(&self, out: &mut Vec<TabId>) {
        match self {
            Self::Leaf { tab_id, .. } => {
                if let Some(id) = tab_id {
                    out.push(*id);
                }
            }
            Self::Branch { first, second, .. } => {
                first.collect_tabs(out);
                second.collect_tabs(out);
            }
        }
    }

    fn collect_panes(&self, out: &mut Vec<PaneId>) {
        match self {
            Self::Leaf { pane_id, .. } => out.push(*pane_id),
            Self::Branch { first, second, .. } => {
                first.collect_panes(out);
                second.collect_panes(out);
            }
        }
    }

    /// Computes exact viewport rectangles for all leaves given the container bounds and divider gap.
    #[must_use]
    pub fn compute_rects(&self, bounds: ViewportRect, divider_px: f32) -> Vec<(PaneId, Option<TabId>, ViewportRect)> {
        let mut out = Vec::new();
        self.compute_rects_inner(bounds, divider_px.max(0.0), &mut out);
        out
    }

    fn compute_rects_inner(
        &self,
        bounds: ViewportRect,
        divider_px: f32,
        out: &mut Vec<(PaneId, Option<TabId>, ViewportRect)>,
    ) {
        match self {
            Self::Leaf { pane_id, tab_id } => out.push((*pane_id, *tab_id, bounds)),
            Self::Branch {
                direction,
                ratio,
                first,
                second,
            } => {
                let r = ratio.clamp(Self::MIN_RATIO, Self::MAX_RATIO);
                match direction {
                    SplitDirection::Vertical => {
                        let usable_w = (bounds.width - divider_px).max(0.0);
                        let first_w = usable_w * r;
                        let second_w = (usable_w - first_w).max(0.0);
                        let first_rect = ViewportRect {
                            width: first_w,
                            ..bounds
                        };
                        let second_rect = ViewportRect {
                            x: bounds.x + first_w + divider_px,
                            width: second_w,
                            ..bounds
                        };
                        first.compute_rects_inner(first_rect, divider_px, out);
                        second.compute_rects_inner(second_rect, divider_px, out);
                    }
                    SplitDirection::Horizontal => {
                        let usable_h = (bounds.height - divider_px).max(0.0);
                        let first_h = usable_h * r;
                        let second_h = (usable_h - first_h).max(0.0);
                        let first_rect = ViewportRect {
                            height: first_h,
                            ..bounds
                        };
                        let second_rect = ViewportRect {
                            y: bounds.y + first_h + divider_px,
                            height: second_h,
                            ..bounds
                        };
                        first.compute_rects_inner(first_rect, divider_px, out);
                        second.compute_rects_inner(second_rect, divider_px, out);
                    }
                }
            }
        }
    }
}

/// Editorial Reader Mode color theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ReaderTheme {
    #[default]
    Light,
    Sepia,
    Night,
}

/// Clean extracted article rendered in Editorial Reader Mode (`Alt+R`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReaderArticle {
    pub title: String,
    pub byline: Option<String>,
    pub source_url: String,
    pub paragraphs: Vec<String>,
}

/// Active media / live stream playback state for Global Media Controls & PiP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaPlaybackState {
    pub tab_id: TabId,
    pub title: String,
    pub playing: bool,
    pub pip_active: bool,
}

/// Floating Find-in-Page (`Ctrl+F`) search state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindInPageState {
    pub open: bool,
    pub query: String,
    pub active_match: usize,
    pub total_matches: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_profiles_enforce_ephemeral_invariants() {
        let persistent = ContainerProfile::persistent("Work", "#2563EB");
        assert!(!persistent.is_ephemeral);
        assert_eq!(persistent.storage_dir, Some(persistent.id.as_uuid_string()));
        assert_eq!(persistent.shield_mode, ShieldMode::Standard);

        let ephemeral = ContainerProfile::ephemeral("Disposable", "#EF4444");
        assert!(ephemeral.is_ephemeral);
        assert!(ephemeral.storage_dir.is_none());
        assert_eq!(ephemeral.shield_mode, ShieldMode::Strict);
    }

    #[test]
    fn tab_suspension_policy_respects_pinned_and_audible() {
        let space_id = SpaceId::new();
        let container_id = ContainerId::new();
        let mut tab = Tab::new(space_id, container_id, "https://example.com");

        assert!(tab.navigation.is_secure);
        assert!(tab.can_suspend());

        tab.is_pinned = true;
        assert!(!tab.can_suspend());

        tab.is_pinned = false;
        tab.is_audible = true;
        assert!(!tab.can_suspend());

        tab.is_audible = false;
        tab.is_suspended = true;
        assert!(!tab.can_suspend());
    }

    #[test]
    fn split_node_splits_computes_rects_and_collapses() {
        let tab_a = TabId::new();
        let tab_b = TabId::new();
        let pane_a = PaneId::new();

        let mut tree = SplitNode::leaf_with_id(pane_a, Some(tab_a));

        let invalid = tree.split_pane(pane_a, SplitDirection::Vertical, 0.05, Some(tab_b));
        assert!(matches!(invalid, Err(CoreError::InvalidSplitRatio(_))));

        let pane_b = tree
            .split_pane(pane_a, SplitDirection::Vertical, 0.5, Some(tab_b))
            .expect("valid split ratio");

        assert_eq!(tree.pane_ids(), vec![pane_a, pane_b]);

        let bounds = ViewportRect {
            x: 240.0,
            y: 40.0,
            width: 1004.0,
            height: 760.0,
            scale_factor: 2.0,
        };
        let rects = tree.compute_rects(bounds, 4.0);
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0].0, pane_a);
        assert_eq!(rects[0].2.x, 240.0);
        assert_eq!(rects[0].2.width, 500.0);
        assert_eq!(rects[1].0, pane_b);
        assert_eq!(rects[1].2.x, 744.0);
        assert_eq!(rects[1].2.width, 500.0);

        let collapsed = tree
            .remove_pane(pane_a)
            .expect("pane_a exists")
            .expect("sibling remains");
        assert_eq!(collapsed.pane_ids(), vec![pane_b]);
    }
}
