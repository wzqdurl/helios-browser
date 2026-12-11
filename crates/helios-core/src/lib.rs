#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod bus;
pub mod commands;
pub mod engine;
pub mod error;
pub mod lifecycle;
pub mod model;
pub mod ports;

pub use bus::{
    BrowserCommand, BrowserEvent, EngineOutput, StorageCommand, UiCommand, UiEvent,
    normalize_user_input, normalize_user_input_with_engine,
};
pub use commands::{CommandAction, CommandItem, CommandRegistry};
pub use engine::{CoreEngine, HELIOS_HOME_URL};
pub use error::CoreError;
pub use lifecycle::{DEFAULT_SUSPEND_TIMEOUT_MS, TabSuspender};
pub use model::{
    AppSettings, BookmarkItem, ContainerId, ContainerProfile, DetectedBrowser, DownloadRecord,
    DownloadStatus, ExitIpCheckResult, FindInPageState, FingerprintProfile, FingerprintTemplate,
    ImportSelection, ImportSummary, ImportedAccount, MediaPlaybackState, NavigationState, PaneId,
    ProxyConfig, QuickAccessSite, ReaderArticle, ReaderTheme, SavedCredential, SearchEngine,
    ShieldMode, SitePermissions, Space, SpaceId, SplitDirection, SplitNode, SyncEvent, Tab, TabId,
    ViewportRect, WindowId,
};
pub use ports::{
    BrowserEngine, CosmeticPayload, HistoryEntry, HistoryHit, SessionSnapshot, ShieldDecision,
    ShieldPort, ShieldRule, ShieldStats, StoragePort,
};
