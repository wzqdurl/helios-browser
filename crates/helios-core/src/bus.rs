use serde::{Deserialize, Serialize};

use crate::model::{
    AppSettings, ContainerId, ContainerProfile, DownloadRecord, NavigationState, PaneId,
    SearchEngine, Space, SpaceId, SplitDirection, SplitNode, Tab, TabId, ViewportRect,
};
use crate::ports::{HistoryEntry, ShieldRule};

/// Commands sent from `helios-ui` (or keyboard shortcuts) into `CoreEngine`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum UiCommand {
    CreateSpace {
        name: String,
        color: String,
        is_ephemeral: bool,
    },
    SelectSpace(SpaceId),
    RenameSpace {
        space_id: SpaceId,
        name: String,
    },
    DeleteSpace(SpaceId),
    CreateTab {
        space_id: Option<SpaceId>,
        container_id: Option<ContainerId>,
        url: Option<String>,
    },
    CloseTab(TabId),
    SelectTab(TabId),
    Navigate {
        tab_id: TabId,
        input: String,
    },
    GoBack(TabId),
    GoForward(TabId),
    Reload {
        tab_id: TabId,
        ignore_cache: bool,
    },
    SyncViewportBounds(ViewportRect),
    OpenDevTools(TabId),
    ToggleSidebar,
    ToggleShieldForActiveSite,
    SplitActiveTab {
        direction: SplitDirection,
        /// Optional existing tab (even from a different Container) to place in the new pane.
        target_tab_id: Option<TabId>,
    },
    ResizeSplit {
        ratio: f32,
    },
    CloseSplitPane(PaneId),
    SuspendInactiveTabs {
        now_unix_ms: i64,
    },
    UpdateSettings(AppSettings),
    BrowserCallback(BrowserEvent),
}

/// Callbacks emitted by `helios-cef` handlers (Display/Load/LifeSpan) back to `CoreEngine`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrowserEvent {
    TitleChanged {
        tab_id: TabId,
        title: String,
    },
    AddressChanged {
        tab_id: TabId,
        url: String,
    },
    FaviconUrlChanged {
        tab_id: TabId,
        favicon_url: String,
    },
    LoadingStateChanged {
        tab_id: TabId,
        is_loading: bool,
        can_go_back: bool,
        can_go_forward: bool,
    },
    PopupRequested {
        source_tab_id: TabId,
        container_id: ContainerId,
        target_url: String,
    },
    BrowserClosed {
        tab_id: TabId,
    },
    ShieldBlocked {
        tab_id: Option<TabId>,
        container_id: ContainerId,
        url: String,
        rule: Option<String>,
    },
}

/// Imperative commands produced by `CoreEngine` for `helios-cef` (`BrowserEngine`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BrowserCommand {
    EnsureContainer(ContainerProfile),
    CreateTab {
        tab: Tab,
        viewport: ViewportRect,
    },
    CloseTab(TabId),
    SuspendTab(TabId),
    Navigate {
        tab_id: TabId,
        url: String,
    },
    GoBack(TabId),
    GoForward(TabId),
    Reload {
        tab_id: TabId,
        ignore_cache: bool,
    },
    SyncViewports(Vec<(TabId, ViewportRect)>),
    OpenDevTools(TabId),
}

/// Persistence commands produced by `CoreEngine` for `helios-storage` (`StoragePort`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StorageCommand {
    SaveContainer(ContainerProfile),
    DeleteContainer(ContainerId),
    SaveSpace(Space),
    DeleteSpace(SpaceId),
    SaveTab(Tab),
    DeleteTab(TabId),
    RecordHistory(HistoryEntry),
    SaveShieldRule(ShieldRule),
    SaveSplitLayout {
        space_id: SpaceId,
        layout: SplitNode,
    },
    SaveSettings(AppSettings),
    SaveFavicon {
        domain: String,
        mime_type: String,
        bytes: Vec<u8>,
    },
    UpsertSiteVisit {
        domain: String,
        url: String,
        title: String,
        visited_at_unix_ms: i64,
    },
    SetSitePinned {
        domain: String,
        url: String,
        title: String,
        pinned: bool,
    },
    RemoveQuickSite(String),
    ClearHistory,
    RecordDownload(DownloadRecord),
}

/// Reactive events emitted by `CoreEngine` to notify `helios-ui`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiEvent {
    SpaceCreated(SpaceId),
    SpaceDeleted(SpaceId),
    ActiveSpaceChanged(SpaceId),
    TabCreated(TabId),
    TabClosed(TabId),
    ActiveTabChanged(Option<TabId>),
    NavigationUpdated {
        tab_id: TabId,
        navigation: NavigationState,
    },
    SidebarToggled {
        collapsed: bool,
    },
    ShieldBlocked {
        tab_id: Option<TabId>,
        tab_count: u64,
        global_count: u64,
    },
    ShieldSiteToggled {
        container_id: ContainerId,
        domain: String,
        paused: bool,
    },
    SplitLayoutChanged {
        space_id: SpaceId,
    },
    TabSuspended(TabId),
    TabRestored(TabId),
    SettingsUpdated,
    FaviconUrlUpdated {
        tab_id: TabId,
        domain: String,
        favicon_url: String,
    },
}

/// Combined side effects produced by a single `CoreEngine::dispatch` transition.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct EngineOutput {
    pub browser_commands: Vec<BrowserCommand>,
    pub storage_commands: Vec<StorageCommand>,
    pub ui_events: Vec<UiEvent>,
}

/// Normalizes omnibox / address bar input into a navigable URL.
///
/// Rules:
/// - Empty input -> `about:blank`
/// - Explicit supported scheme (`https://`, `http://`, `file://`, `about:`, `helios://`, `data:`) -> unchanged
/// - `localhost` or IPv4 host -> prepends `http://`
/// - Domain-like token (no whitespace, contains `.`, non-empty host parts) -> prepends `https://`
/// - Anything else -> DuckDuckGo search URL with RFC 3986 percent-encoding
#[must_use]
pub fn normalize_user_input(raw: &str) -> String {
    normalize_user_input_with_engine(raw, SearchEngine::DuckDuckGo)
}

/// Normalizes omnibox / Sky Home search bar input using the configured `SearchEngine`.
#[must_use]
pub fn normalize_user_input_with_engine(raw: &str, engine: SearchEngine) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::from("about:blank");
    }

    let lower = trimmed.to_ascii_lowercase();
    for scheme in [
        "https://",
        "http://",
        "file://",
        "about:",
        "helios://",
        "devtools://",
        "data:",
    ] {
        if lower.starts_with(scheme) {
            return trimmed.to_string();
        }
    }

    if !trimmed.chars().any(char::is_whitespace) {
        let host_part = trimmed.split('/').next().unwrap_or("");
        let host_no_port = host_part.split(':').next().unwrap_or("");

        if host_no_port.eq_ignore_ascii_case("localhost") || is_ipv4(host_no_port) {
            return format!("http://{trimmed}");
        }

        if is_domain_like(host_no_port) {
            return format!("https://{trimmed}");
        }
    }

    engine.build_search_url(&percent_encode_query(trimmed))
}

fn is_ipv4(host: &str) -> bool {
    let mut parts = host.split('.');
    let mut count = 0usize;
    for part in parts.by_ref() {
        if part.is_empty() || part.parse::<u8>().is_err() {
            return false;
        }
        count += 1;
    }
    count == 4
}

fn is_domain_like(host: &str) -> bool {
    if !host.contains('.') || host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let tld = labels[labels.len() - 1];
    if tld.len() < 2 || !tld.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

fn percent_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            other => {
                use std::fmt::Write as _;
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_explicit_schemes_and_empty_input() {
        assert_eq!(normalize_user_input("   "), "about:blank");
        assert_eq!(
            normalize_user_input("https://rust-lang.org"),
            "https://rust-lang.org"
        );
        assert_eq!(
            normalize_user_input("http://example.com/path"),
            "http://example.com/path"
        );
        assert_eq!(normalize_user_input("about:blank"), "about:blank");
    }

    #[test]
    fn normalizes_bare_domains_and_local_hosts() {
        assert_eq!(normalize_user_input("github.com"), "https://github.com");
        assert_eq!(
            normalize_user_input("docs.rs/iced/latest"),
            "https://docs.rs/iced/latest"
        );
        assert_eq!(
            normalize_user_input("localhost:3000"),
            "http://localhost:3000"
        );
        assert_eq!(
            normalize_user_input("127.0.0.1:8080/api"),
            "http://127.0.0.1:8080/api"
        );
    }

    #[test]
    fn normalizes_search_queries_with_encoding() {
        assert_eq!(
            normalize_user_input("rust cef browser"),
            "https://duckduckgo.com/?q=rust+cef+browser"
        );
        assert_eq!(
            normalize_user_input("c++ & rust"),
            "https://duckduckgo.com/?q=c%2B%2B+%26+rust"
        );
        assert_eq!(
            normalize_user_input("helios"),
            "https://duckduckgo.com/?q=helios"
        );
    }
}
