use std::sync::Arc;
use std::sync::mpsc::Sender;

use helios_core::{BrowserEvent, ContainerId, TabId};
use helios_shield::HeliosShield;

use crate::network::HeliosResourceRequestHandler;

/// Handles browser creation, popup isolation (`OnBeforePopup`), and teardown (`OnBeforeClose`).
pub struct HeliosLifeSpanHandler {
    tab_id: TabId,
    container_id: ContainerId,
    event_tx: Sender<BrowserEvent>,
}

impl HeliosLifeSpanHandler {
    #[must_use]
    pub fn new(tab_id: TabId, container_id: ContainerId, event_tx: Sender<BrowserEvent>) -> Self {
        Self {
            tab_id,
            container_id,
            event_tx,
        }
    }

    pub fn on_after_created(&self) {
        tracing::debug!(tab_id = %self.tab_id, container_id = %self.container_id, "CEF browser created");
    }

    /// Intercepts `window.open` popups to prevent unmanaged windows and preserve container isolation.
    /// Returning `true` cancels CEF's default popup window and opens a managed tab in the same container.
    pub fn on_before_popup(&self, target_url: &str) -> bool {
        let _ = self.event_tx.send(BrowserEvent::PopupRequested {
            source_tab_id: self.tab_id,
            container_id: self.container_id,
            target_url: target_url.to_string(),
        });
        true
    }

    pub fn on_before_close(&self) {
        tracing::debug!(tab_id = %self.tab_id, "CEF browser closing");
        let _ = self
            .event_tx
            .send(BrowserEvent::BrowserClosed { tab_id: self.tab_id });
    }
}

/// Forwards page title and address bar updates from CEF to `helios-core`.
pub struct HeliosDisplayHandler {
    tab_id: TabId,
    event_tx: Sender<BrowserEvent>,
}

impl HeliosDisplayHandler {
    #[must_use]
    pub fn new(tab_id: TabId, event_tx: Sender<BrowserEvent>) -> Self {
        Self { tab_id, event_tx }
    }

    pub fn on_title_change(&self, title: &str) {
        let _ = self.event_tx.send(BrowserEvent::TitleChanged {
            tab_id: self.tab_id,
            title: title.to_string(),
        });
    }

    pub fn on_address_change(&self, url: &str) {
        let _ = self.event_tx.send(BrowserEvent::AddressChanged {
            tab_id: self.tab_id,
            url: url.to_string(),
        });
    }

    /// Implements `CefDisplayHandler::OnFaviconURLChange`: captures the site's real `.png` / `.ico`
    /// favicon URL and forwards it to `helios-core` for SQLite caching and UI rendering.
    pub fn on_favicon_urlchange(&self, icon_urls: &[String]) {
        let selected = icon_urls
            .iter()
            .find(|u| {
                let lower = u.to_ascii_lowercase();
                lower.ends_with(".png") || lower.contains(".png?")
            })
            .or_else(|| icon_urls.iter().find(|u| !u.trim().is_empty()));

        if let Some(favicon_url) = selected {
            let _ = self.event_tx.send(BrowserEvent::FaviconUrlChanged {
                tab_id: self.tab_id,
                favicon_url: favicon_url.clone(),
            });
        }
    }
}

/// Forwards loading state and back/forward history availability from CEF to `helios-core`.
pub struct HeliosLoadHandler {
    tab_id: TabId,
    event_tx: Sender<BrowserEvent>,
}

impl HeliosLoadHandler {
    #[must_use]
    pub fn new(tab_id: TabId, event_tx: Sender<BrowserEvent>) -> Self {
        Self { tab_id, event_tx }
    }

    pub fn on_loading_state_change(
        &self,
        is_loading: bool,
        can_go_back: bool,
        can_go_forward: bool,
    ) {
        let _ = self.event_tx.send(BrowserEvent::LoadingStateChanged {
            tab_id: self.tab_id,
            is_loading,
            can_go_back,
            can_go_forward,
        });
    }
}

/// Tags every download with its originating `ContainerId` so downloads never cross container
/// cookie/session boundaries.
#[derive(Debug, Clone)]
pub struct HeliosDownloadHandler {
    tab_id: TabId,
    container_id: ContainerId,
}

impl HeliosDownloadHandler {
    #[must_use]
    pub const fn new(tab_id: TabId, container_id: ContainerId) -> Self {
        Self {
            tab_id,
            container_id,
        }
    }

    #[must_use]
    pub const fn container_id(&self) -> ContainerId {
        self.container_id
    }

    /// Computes an isolated download metadata tag bound to the originating container.
    #[must_use]
    pub fn tag_download(&self, suggested_filename: &str, url: &str) -> DownloadDescriptor {
        tracing::info!(
            tab_id = %self.tab_id,
            container_id = %self.container_id,
            filename = suggested_filename,
            "Download initiated inside isolated container"
        );
        DownloadDescriptor {
            tab_id: self.tab_id,
            container_id: self.container_id,
            suggested_filename: suggested_filename.to_string(),
            url: url.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadDescriptor {
    pub tab_id: TabId,
    pub container_id: ContainerId,
    pub suggested_filename: String,
    pub url: String,
}

/// Aggregates all per-tab CEF client handlers (`LifeSpan`, `Display`, `Load`, `Download`, `Request`).
pub struct HeliosClient {
    tab_id: TabId,
    container_id: ContainerId,
    shield: Arc<HeliosShield>,
    event_tx: Sender<BrowserEvent>,
    life_span: HeliosLifeSpanHandler,
    display: HeliosDisplayHandler,
    load: HeliosLoadHandler,
    download: HeliosDownloadHandler,
}

impl HeliosClient {
    #[must_use]
    pub fn new(
        tab_id: TabId,
        container_id: ContainerId,
        shield: Arc<HeliosShield>,
        event_tx: Sender<BrowserEvent>,
    ) -> Self {
        Self {
            tab_id,
            container_id,
            shield,
            event_tx: event_tx.clone(),
            life_span: HeliosLifeSpanHandler::new(tab_id, container_id, event_tx.clone()),
            display: HeliosDisplayHandler::new(tab_id, event_tx.clone()),
            load: HeliosLoadHandler::new(tab_id, event_tx),
            download: HeliosDownloadHandler::new(tab_id, container_id),
        }
    }

    /// Implements `CefRequestHandler::GetResourceRequestHandler` for frame, XHR/fetch, and media requests.
    #[must_use]
    pub fn get_resource_request_handler(&self) -> HeliosResourceRequestHandler {
        HeliosResourceRequestHandler::new(
            Some(self.tab_id),
            self.container_id,
            Arc::clone(&self.shield),
            Some(self.event_tx.clone()),
        )
    }

    #[must_use]
    pub const fn tab_id(&self) -> TabId {
        self.tab_id
    }

    #[must_use]
    pub const fn container_id(&self) -> ContainerId {
        self.container_id
    }

    #[must_use]
    pub const fn life_span_handler(&self) -> &HeliosLifeSpanHandler {
        &self.life_span
    }

    #[must_use]
    pub const fn display_handler(&self) -> &HeliosDisplayHandler {
        &self.display
    }

    #[must_use]
    pub const fn load_handler(&self) -> &HeliosLoadHandler {
        &self.load
    }

    #[must_use]
    pub const fn download_handler(&self) -> &HeliosDownloadHandler {
        &self.download
    }
}
