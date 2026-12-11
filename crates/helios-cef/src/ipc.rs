use std::collections::HashMap;
use std::sync::Mutex;

use helios_core::{CoreError, CosmeticPayload, TabId};
use serde::{Deserialize, Serialize};

/// CEF `CefProcessMessage` channel used to push cosmetic CSS and early scriptlets from
/// `apps/helios` (browser process) to `apps/helios-helper` (renderer process).
pub const IPC_CHANNEL_INJECT_COSMETIC: &str = "helios.shield.inject_cosmetic";

/// Wire message serialized into a `CefProcessMessage` payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CosmeticIpcMessage {
    pub tab_id: TabId,
    pub url: String,
    pub payload: CosmeticPayload,
}

impl CosmeticIpcMessage {
    pub fn to_json(&self) -> Result<String, CoreError> {
        serde_json::to_string(self)
            .map_err(|err| CoreError::BrowserEngine(format!("failed to encode cosmetic IPC: {err}")))
    }

    pub fn from_json(raw: &str) -> Result<Self, CoreError> {
        serde_json::from_str(raw)
            .map_err(|err| CoreError::BrowserEngine(format!("failed to decode cosmetic IPC: {err}")))
    }
}

/// Renderer-side `CefRenderProcessHandler` hosted inside `apps/helios-helper`.
/// Receives `helios.shield.inject_cosmetic` IPC payloads and builds the early-execution
/// scriptlet + `<style data-helios-shield>` injection script evaluated in `OnContextCreated`
/// before video/audio players (YouTube / Spotify Web) initialize.
#[derive(Debug, Default)]
pub struct HeliosRenderProcessHandler {
    pending_payloads: Mutex<HashMap<TabId, CosmeticPayload>>,
}

impl HeliosRenderProcessHandler {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_browser_created(&self, tab_id: TabId) {
        tracing::trace!(tab_id = %tab_id, "Renderer process browser created");
    }

    /// Handles incoming `CefProcessMessage` from the browser process.
    /// Returns `true` if the message was consumed by `helios.shield.inject_cosmetic`.
    pub fn on_process_message_received(
        &self,
        channel_name: &str,
        json_payload: &str,
    ) -> Result<bool, CoreError> {
        if channel_name != IPC_CHANNEL_INJECT_COSMETIC {
            return Ok(false);
        }

        let msg = CosmeticIpcMessage::from_json(json_payload)?;
        let mut guard = self
            .pending_payloads
            .lock()
            .map_err(|_| CoreError::BrowserEngine(String::from("renderer payload lock poisoned")))?;
        guard.insert(msg.tab_id, msg.payload);
        Ok(true)
    }

    /// Invoked on `OnContextCreated` (document_start) before page scripts execute.
    /// Returns the combined JS bundle (scriptlets first, then `<style>` CSS injector) ready
    /// for `CefFrame::ExecuteJavaScript`.
    #[must_use]
    pub fn build_context_injection_script(&self, tab_id: TabId) -> Option<String> {
        let payload = self
            .pending_payloads
            .lock()
            .ok()
            .and_then(|guard| guard.get(&tab_id).cloned())?;

        build_injection_bundle(&payload)
    }
}

/// Compiles `CosmeticPayload` into a single early-execution JavaScript snippet:
/// 1. Runs uBO/adblock-rust `injected_script` (e.g. `json-prune`, `set-constant`) immediately.
/// 2. Installs a `<style data-helios-shield="1">` element on `document.documentElement` as soon
///    as the root node exists so ad containers never flash.
#[must_use]
pub fn build_injection_bundle(payload: &CosmeticPayload) -> Option<String> {
    let has_script = !payload.injected_script.trim().is_empty();
    let has_css = !payload.css_rules.trim().is_empty();
    if !has_script && !has_css {
        return None;
    }

    let mut out = String::new();
    if has_script {
        out.push_str(&payload.injected_script);
        out.push('\n');
    }

    if has_css {
        if let Ok(escaped_css) = serde_json::to_string(&payload.css_rules) {
            out.push_str("(()=>{const css=");
            out.push_str(&escaped_css);
            out.push_str(";const inject=()=>{if(!document.documentElement)return false;let el=document.getElementById('helios-shield-css');if(!el){el=document.createElement('style');el.id='helios-shield-css';el.setAttribute('data-helios-shield','1');document.documentElement.appendChild(el);}el.textContent=css;return true;};if(!inject()){document.addEventListener('DOMContentLoaded',inject,{once:true});}})();");
        }
    }

    Some(out)
}
