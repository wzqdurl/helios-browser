use std::sync::Arc;
use std::sync::mpsc::Sender;

use helios_core::{BrowserEvent, ContainerId, ShieldDecision, ShieldPort, TabId};
use helios_shield::HeliosShield;

/// Mirror of CEF's `cef_resource_type_t` covering frames, XHR/fetch, HLS/DASH media, beacons, and workers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CefResourceType {
    MainFrame,
    SubFrame,
    Stylesheet,
    Script,
    Image,
    FontResource,
    Xhr,
    Fetch,
    Ping,
    Media,
    ServiceWorker,
    Other,
}

/// Zero-allocation mapping from `CefResourceType` to `adblock-rust` resource strings.
#[must_use]
pub const fn map_cef_resource_type(rt: CefResourceType) -> &'static str {
    match rt {
        CefResourceType::MainFrame => "document",
        CefResourceType::SubFrame => "subdocument",
        CefResourceType::Stylesheet => "stylesheet",
        CefResourceType::Script => "script",
        CefResourceType::Image => "image",
        CefResourceType::FontResource => "font",
        CefResourceType::Xhr | CefResourceType::Fetch => "xmlhttprequest",
        CefResourceType::Ping => "ping",
        CefResourceType::Media => "media",
        CefResourceType::ServiceWorker | CefResourceType::Other => "other",
    }
}

/// Mirror of CEF's `cef_return_value_t` for `OnBeforeResourceLoad`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CefReturnValue {
    Continue,
    Cancel,
}

/// Mutable view of an outgoing network request evaluated on CEF's `TID_IO` thread.
#[derive(Debug, Clone)]
pub struct InterceptedRequest {
    pub url: String,
    pub source_url: String,
    pub resource_type: CefResourceType,
    pub headers: Vec<(String, String)>,
}

impl InterceptedRequest {
    #[must_use]
    pub fn new(
        url: impl Into<String>,
        source_url: impl Into<String>,
        resource_type: CefResourceType,
    ) -> Self {
        Self {
            url: url.into(),
            source_url: source_url.into(),
            resource_type,
            headers: Vec::new(),
        }
    }

    pub fn strip_header_ignore_case(&mut self, name: &str) {
        self.headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
    }
}

/// Native CEF `CefResourceRequestHandler` wired to `HeliosShield` (lock-free on `TID_IO`).
/// Attached to both `HeliosClient` (tab/frame requests) and `HeliosRequestContextHandler`
/// (Service Workers, prefetch, background requests).
pub struct HeliosResourceRequestHandler {
    tab_id: Option<TabId>,
    container_id: ContainerId,
    shield: Arc<HeliosShield>,
    event_tx: Option<Sender<BrowserEvent>>,
}

impl HeliosResourceRequestHandler {
    #[must_use]
    pub fn new(
        tab_id: Option<TabId>,
        container_id: ContainerId,
        shield: Arc<HeliosShield>,
        event_tx: Option<Sender<BrowserEvent>>,
    ) -> Self {
        Self {
            tab_id,
            container_id,
            shield,
            event_tx,
        }
    }

    /// Invoked on CEF's `TID_IO` thread before any TCP/QUIC packet leaves the machine.
    /// Returns `CefReturnValue::Cancel` (`RV_CANCEL`) on blocked requests, rewrites to
    /// surrogate `data:` URLs when applicable, or strips tracking parameters/headers.
    pub fn on_before_resource_load(&self, request: &mut InterceptedRequest) -> CefReturnValue {
        let rtype = map_cef_resource_type(request.resource_type);

        match self.shield.evaluate_request(
            &request.url,
            &request.source_url,
            rtype,
            self.container_id,
        ) {
            ShieldDecision::Block {
                matched_rule,
                redirect_data_url,
            } => {
                if let Some(ref tx) = self.event_tx {
                    let _ = tx.send(BrowserEvent::ShieldBlocked {
                        tab_id: self.tab_id,
                        container_id: self.container_id,
                        url: request.url.clone(),
                        rule: matched_rule,
                    });
                }

                if let Some(surrogate) = redirect_data_url {
                    request.url = surrogate;
                    return CefReturnValue::Continue;
                }

                CefReturnValue::Cancel
            }
            ShieldDecision::Allow { sanitized_url } => {
                if let Some(clean) = sanitized_url {
                    request.url = clean;
                }
                request.strip_header_ignore_case("X-Client-Data");
                CefReturnValue::Continue
            }
        }
    }

    /// Invoked on `OnResourceRedirect` to catch trackers cloaked behind first-party 302/307 redirects.
    /// Returns `true` if the redirect target was blocked (clearing `new_url` to abort the hop).
    pub fn on_resource_redirect(
        &self,
        source_url: &str,
        resource_type: CefResourceType,
        new_url: &mut String,
    ) -> bool {
        let rtype = map_cef_resource_type(resource_type);
        match self
            .shield
            .evaluate_request(new_url, source_url, rtype, self.container_id)
        {
            ShieldDecision::Block {
                matched_rule,
                redirect_data_url,
            } => {
                if let Some(ref tx) = self.event_tx {
                    let _ = tx.send(BrowserEvent::ShieldBlocked {
                        tab_id: self.tab_id,
                        container_id: self.container_id,
                        url: new_url.clone(),
                        rule: matched_rule,
                    });
                }
                if let Some(surrogate) = redirect_data_url {
                    *new_url = surrogate;
                    false
                } else {
                    new_url.clear();
                    true
                }
            }
            ShieldDecision::Allow { sanitized_url } => {
                if let Some(clean) = sanitized_url {
                    *new_url = clean;
                }
                false
            }
        }
    }
}
