#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod app;
pub mod client;
pub mod context;
pub mod ffi;
pub mod ipc;
pub mod local_api;
pub mod network;
pub mod osr;
pub mod platform;
pub mod preconnect;
pub mod proxy_check;
pub mod reader;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use helios_core::{
    BrowserCommand, BrowserEngine, BrowserEvent, ContainerId, ContainerProfile, CoreError, Tab,
    TabId, ViewportRect,
};
use helios_shield::HeliosShield;
use thiserror::Error;

pub use app::{AtomicPumpWaker, HeliosApp, HeliosBrowserProcessHandler, MessagePumpWaker};
pub use client::{
    DownloadDescriptor, HeliosClient, HeliosDisplayHandler, HeliosDownloadHandler,
    HeliosLifeSpanHandler, HeliosLoadHandler,
};
pub use context::{
    ContainerContextManager, ContainerEntry, ContainerIsolationPrefs, HeliosRequestContextHandler,
};
pub use ffi::{
    CefCommandLine, DEFAULT_JS_MAX_OLD_SPACE_MB, DISABLED_CHROMIUM_FEATURES, RawParentHandle,
    ZERO_TELEMETRY_SWITCHES, is_cef_sdk_linked,
};
pub use ipc::{
    CosmeticIpcMessage, HeliosRenderProcessHandler, IPC_CHANNEL_INJECT_COSMETIC,
    build_injection_bundle,
};
pub use local_api::LocalApiServer;
pub use network::{
    CefResourceType, CefReturnValue, HeliosResourceRequestHandler, InterceptedRequest,
    map_cef_resource_type,
};
pub use osr::{OsrFrameBuffer, encode_rgba_png};
pub use platform::{NativeBounds, NativeChildView, compute_native_bounds};
pub use preconnect::{extract_origin_host_port, speculative_preconnect};
pub use proxy_check::check_exit_ip;
pub use reader::extract_reader_article;

/// Configuration for initializing the Chromium Embedded Framework runtime.
#[derive(Debug, Clone)]
pub struct CefRuntimeConfig {
    pub root_cache_path: PathBuf,
    pub browser_subprocess_path: Option<PathBuf>,
    /// Must remain `true` on both macOS and Windows per CLAUDE.md.
    pub external_message_pump: bool,
    /// Configurable V8 `--max-old-space-size` cap per renderer (default 256 MB).
    pub max_js_heap_mb: u32,
}

impl CefRuntimeConfig {
    #[must_use]
    pub fn new(root_cache_path: PathBuf) -> Self {
        Self {
            root_cache_path,
            browser_subprocess_path: None,
            external_message_pump: true,
            max_js_heap_mb: DEFAULT_JS_MAX_OLD_SPACE_MB,
        }
    }
}

#[derive(Debug, Error)]
pub enum CefError {
    #[error("external_message_pump must be enabled on all platforms")]
    ExternalMessagePumpRequired,

    #[error("failed to initialize CEF runtime: {0}")]
    InitializationFailed(String),
}

struct ManagedBrowser {
    client: HeliosClient,
    context: Arc<ContainerEntry>,
    view: NativeChildView,
    osr_buffer: OsrFrameBuffer,
    current_url: String,
    history: Vec<String>,
    history_index: usize,
}

struct BridgeState {
    parent_handle: RawParentHandle,
    parent_height_logical: f32,
    browsers: HashMap<TabId, ManagedBrowser>,
}

/// Bridge between `helios-core` and Chromium Embedded Framework.
pub struct CefBridge {
    config: CefRuntimeConfig,
    shield: Arc<HeliosShield>,
    app: HeliosApp,
    waker: Arc<AtomicPumpWaker>,
    contexts: ContainerContextManager,
    event_tx: Sender<BrowserEvent>,
    event_rx: Mutex<Receiver<BrowserEvent>>,
    state: Mutex<BridgeState>,
}

impl CefBridge {
    pub fn new(config: CefRuntimeConfig, shield: Arc<HeliosShield>) -> Result<Self, CefError> {
        if !config.external_message_pump {
            return Err(CefError::ExternalMessagePumpRequired);
        }

        let waker = Arc::new(AtomicPumpWaker::new());
        let app = HeliosApp::with_js_heap_limit(waker.clone(), config.max_js_heap_mb);
        let contexts = ContainerContextManager::new(config.root_cache_path.clone(), Arc::clone(&shield));
        let (event_tx, event_rx) = mpsc::channel();

        let mut cmd_line = CefCommandLine::new();
        app.on_before_command_line_processing(None, &mut cmd_line);
        tracing::info!(
            cef_sdk_linked = is_cef_sdk_linked(),
            switches = cmd_line.switches().len(),
            max_js_heap_mb = app.js_heap_limit_mb(),
            external_message_pump = config.external_message_pump,
            "CefBridge initialized"
        );

        Ok(Self {
            config,
            shield,
            app,
            waker,
            contexts,
            event_tx,
            event_rx: Mutex::new(event_rx),
            state: Mutex::new(BridgeState {
                parent_handle: RawParentHandle::None,
                parent_height_logical: 800.0,
                browsers: HashMap::new(),
            }),
        })
    }

    #[must_use]
    pub fn config(&self) -> &CefRuntimeConfig {
        &self.config
    }

    #[must_use]
    pub fn shield(&self) -> &Arc<HeliosShield> {
        &self.shield
    }

    #[must_use]
    pub fn app(&self) -> &HeliosApp {
        &self.app
    }

    #[must_use]
    pub fn contexts(&self) -> &ContainerContextManager {
        &self.contexts
    }

    #[must_use]
    pub fn pump_waker(&self) -> &Arc<AtomicPumpWaker> {
        &self.waker
    }

    /// Attaches the native parent window handle (`HWND` / `NSView`) for child browser hosting.
    pub fn attach_parent_window(
        &self,
        parent_handle: RawParentHandle,
        parent_height_logical: f32,
    ) -> Result<(), CoreError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| CoreError::BrowserEngine(String::from("bridge state lock poisoned")))?;
        state.parent_handle = parent_handle;
        state.parent_height_logical = parent_height_logical;
        Ok(())
    }

    /// Feeds a CEF `CefRenderHandler::OnPaint` BGRA8 frame into the tab's reusable OSR buffer
    /// (zero per-frame reallocation when viewport dimensions do not grow).
    pub fn on_paint_frame(
        &self,
        tab_id: TabId,
        width: u32,
        height: u32,
        bgra_pixels: &[u8],
    ) -> Result<bool, CoreError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| CoreError::BrowserEngine(String::from("bridge state lock poisoned")))?;
        let browser = state
            .browsers
            .get_mut(&tab_id)
            .ok_or(CoreError::TabNotFound(tab_id))?;
        Ok(browser.osr_buffer.on_paint_bgra(width, height, bgra_pixels))
    }

    /// Saves the active tab's in-memory `OsrFrameBuffer` directly as a PNG file (zero extra buffer copies).
    pub fn capture_tab_png(
        &self,
        tab_id: TabId,
        output_path: &std::path::Path,
    ) -> Result<(), CoreError> {
        let state = self
            .state
            .lock()
            .map_err(|_| CoreError::BrowserEngine(String::from("bridge state lock poisoned")))?;
        let browser = state
            .browsers
            .get(&tab_id)
            .ok_or(CoreError::TabNotFound(tab_id))?;
        browser
            .osr_buffer
            .save_png(output_path)
            .map_err(|err| CoreError::BrowserEngine(format!("screenshot capture failed: {err}")))
    }

    /// Executes a `BrowserCommand` emitted by `CoreEngine`.
    pub fn execute_command(&self, command: BrowserCommand) -> Result<(), CoreError> {
        match command {
            BrowserCommand::EnsureContainer(profile) => self.ensure_container(&profile),
            BrowserCommand::CreateTab { tab, viewport } => self.create_tab(&tab, viewport),
            BrowserCommand::CloseTab(tab_id) => self.close_tab(tab_id),
            BrowserCommand::SuspendTab(tab_id) => self.suspend_tab(tab_id),
            BrowserCommand::Navigate { tab_id, url } => self.navigate(tab_id, &url),
            BrowserCommand::GoBack(tab_id) => self.go_back(tab_id),
            BrowserCommand::GoForward(tab_id) => self.go_forward(tab_id),
            BrowserCommand::Reload {
                tab_id,
                ignore_cache,
            } => self.reload(tab_id, ignore_cache),
            BrowserCommand::SyncViewports(viewports) => self.sync_viewports(&viewports),
            BrowserCommand::OpenDevTools(tab_id) => self.open_devtools(tab_id),
        }
    }

    /// Drains pending `BrowserEvent` callbacks emitted by CEF handlers for `CoreEngine`.
    pub fn drain_events(&self) -> Vec<BrowserEvent> {
        let Ok(rx) = self.event_rx.lock() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        while let Ok(event) = rx.try_recv() {
            out.push(event);
        }
        out
    }

    /// Unloads a background tab's CEF browser to reclaim renderer RAM without closing the tab in CoreEngine.
    pub fn suspend_tab(&self, tab_id: TabId) -> Result<(), CoreError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| CoreError::BrowserEngine(String::from("bridge state lock poisoned")))?;
        if let Some(mut browser) = state.browsers.remove(&tab_id) {
            browser.view.hide();
            browser.context.release_tab();
            tracing::info!(tab_id = %tab_id, "Suspended CEF browser to reclaim renderer RAM");
        }
        Ok(())
    }

    /// Shuts down CEF cleanly when the main window exits.
    pub fn shutdown(&self) {
        ffi::cef_shutdown();
    }

    /// Builds the cosmetic + scriptlet IPC payload (`helios.shield.inject_cosmetic`) for a tab navigation.
    #[must_use]
    pub fn build_cosmetic_ipc_for_navigation(
        &self,
        tab_id: TabId,
        container_id: ContainerId,
        url: &str,
    ) -> CosmeticIpcMessage {
        let payload = self.shield.cosmetic_resources(url, container_id);
        CosmeticIpcMessage {
            tab_id,
            url: url.to_string(),
            payload,
        }
    }
}

/// Entrypoint invoked by `apps/helios-helper` for CEF subprocesses (Renderer, GPU, Utility).
pub fn run_helper_process() -> Result<i32, CefError> {
    let _render_handler = HeliosRenderProcessHandler::new();
    tracing::info!(
        cef_sdk_linked = is_cef_sdk_linked(),
        ipc_channel = IPC_CHANNEL_INJECT_COSMETIC,
        "helios-helper subprocess starting with HeliosRenderProcessHandler"
    );
    Ok(ffi::cef_execute_helper_process())
}

impl BrowserEngine for CefBridge {
    fn ensure_container(&self, profile: &ContainerProfile) -> Result<(), CoreError> {
        let _ = self.contexts.get_or_create(profile)?;
        Ok(())
    }

    fn destroy_container(&self, container_id: ContainerId) -> Result<(), CoreError> {
        self.contexts.destroy(container_id)
    }

    fn create_tab(&self, tab: &Tab, viewport: ViewportRect) -> Result<(), CoreError> {
        let context = self
            .contexts
            .get(tab.container_id)
            .ok_or(CoreError::ContainerNotFound(tab.container_id))?;

        let mut state = self
            .state
            .lock()
            .map_err(|_| CoreError::BrowserEngine(String::from("bridge state lock poisoned")))?;

        let client = HeliosClient::new(
            tab.id,
            tab.container_id,
            Arc::clone(&self.shield),
            self.event_tx.clone(),
        );
        let mut view = NativeChildView::new(state.parent_handle, 0);
        let parent_h = state.parent_height_logical;
        view.set_bounds(viewport, parent_h);

        context.acquire_tab();
        client.life_span_handler().on_after_created();
        client.display_handler().on_address_change(&tab.navigation.url);
        client
            .display_handler()
            .on_title_change(&derive_fallback_title(&tab.navigation.url));
        client
            .load_handler()
            .on_loading_state_change(false, false, false);

        state.browsers.insert(
            tab.id,
            ManagedBrowser {
                client,
                context,
                view,
                osr_buffer: OsrFrameBuffer::new(),
                current_url: tab.navigation.url.clone(),
                history: vec![tab.navigation.url.clone()],
                history_index: 0,
            },
        );
        Ok(())
    }

    fn close_tab(&self, tab_id: TabId) -> Result<(), CoreError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| CoreError::BrowserEngine(String::from("bridge state lock poisoned")))?;
        if let Some(mut browser) = state.browsers.remove(&tab_id) {
            browser.osr_buffer.release_memory();
            browser.view.hide();
            browser.context.release_tab();
            browser.client.life_span_handler().on_before_close();
        }
        Ok(())
    }

    fn navigate(&self, tab_id: TabId, url: &str) -> Result<(), CoreError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| CoreError::BrowserEngine(String::from("bridge state lock poisoned")))?;
        let browser = state
            .browsers
            .get_mut(&tab_id)
            .ok_or(CoreError::TabNotFound(tab_id))?;

        browser.history.truncate(browser.history_index + 1);
        browser.history.push(url.to_string());
        browser.history_index = browser.history.len().saturating_sub(1);
        browser.current_url = url.to_string();

        browser.client.display_handler().on_address_change(url);
        browser
            .client
            .display_handler()
            .on_title_change(&derive_fallback_title(url));
        browser.client.load_handler().on_loading_state_change(
            false,
            browser.history_index > 0,
            browser.history_index + 1 < browser.history.len(),
        );
        Ok(())
    }

    fn go_back(&self, tab_id: TabId) -> Result<(), CoreError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| CoreError::BrowserEngine(String::from("bridge state lock poisoned")))?;
        let browser = state
            .browsers
            .get_mut(&tab_id)
            .ok_or(CoreError::TabNotFound(tab_id))?;

        if browser.history_index > 0 {
            browser.history_index -= 1;
            let url = browser.history[browser.history_index].clone();
            browser.current_url = url.clone();
            browser.client.display_handler().on_address_change(&url);
            browser
                .client
                .display_handler()
                .on_title_change(&derive_fallback_title(&url));
            browser.client.load_handler().on_loading_state_change(
                false,
                browser.history_index > 0,
                browser.history_index + 1 < browser.history.len(),
            );
        }
        Ok(())
    }

    fn go_forward(&self, tab_id: TabId) -> Result<(), CoreError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| CoreError::BrowserEngine(String::from("bridge state lock poisoned")))?;
        let browser = state
            .browsers
            .get_mut(&tab_id)
            .ok_or(CoreError::TabNotFound(tab_id))?;

        if browser.history_index + 1 < browser.history.len() {
            browser.history_index += 1;
            let url = browser.history[browser.history_index].clone();
            browser.current_url = url.clone();
            browser.client.display_handler().on_address_change(&url);
            browser
                .client
                .display_handler()
                .on_title_change(&derive_fallback_title(&url));
            browser.client.load_handler().on_loading_state_change(
                false,
                browser.history_index > 0,
                browser.history_index + 1 < browser.history.len(),
            );
        }
        Ok(())
    }

    fn reload(&self, tab_id: TabId, ignore_cache: bool) -> Result<(), CoreError> {
        let state = self
            .state
            .lock()
            .map_err(|_| CoreError::BrowserEngine(String::from("bridge state lock poisoned")))?;
        let browser = state
            .browsers
            .get(&tab_id)
            .ok_or(CoreError::TabNotFound(tab_id))?;
        tracing::debug!(tab_id = %tab_id, url = %browser.current_url, ignore_cache, "Reload requested");
        browser.client.load_handler().on_loading_state_change(
            false,
            browser.history_index > 0,
            browser.history_index + 1 < browser.history.len(),
        );
        Ok(())
    }

    fn sync_viewports(&self, viewports: &[(TabId, ViewportRect)]) -> Result<(), CoreError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| CoreError::BrowserEngine(String::from("bridge state lock poisoned")))?;
        let parent_h = state.parent_height_logical;

        for (tab_id, browser) in &mut state.browsers {
            if let Some((_, rect)) = viewports.iter().find(|(id, _)| id == tab_id) {
                browser.view.set_bounds(*rect, parent_h);
            } else {
                browser.view.hide();
            }
        }
        Ok(())
    }

    fn open_devtools(&self, tab_id: TabId) -> Result<(), CoreError> {
        let state = self
            .state
            .lock()
            .map_err(|_| CoreError::BrowserEngine(String::from("bridge state lock poisoned")))?;
        if !state.browsers.contains_key(&tab_id) {
            return Err(CoreError::TabNotFound(tab_id));
        }
        tracing::info!(tab_id = %tab_id, cef_sdk_linked = is_cef_sdk_linked(), "DevTools requested");
        Ok(())
    }

    fn do_message_loop_work(&self) {
        let _ = self.waker.take_pending();
        ffi::cef_do_message_loop_work();
    }
}

fn derive_fallback_title(url: &str) -> String {
    let trimmed = url
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host = trimmed.split('/').next().unwrap_or(trimmed);
    if host.is_empty() {
        String::from("New Tab")
    } else {
        host.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use helios_core::{SpaceId, Tab};

    fn unique_test_root(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!("helios-cef-test-{label}-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn app_applies_zero_telemetry_and_low_ram_switches() {
        let waker = Arc::new(AtomicPumpWaker::new());
        let app = HeliosApp::with_js_heap_limit(waker.clone(), 192);
        let mut cmd = CefCommandLine::new();
        app.on_before_command_line_processing(None, &mut cmd);

        for switch in ZERO_TELEMETRY_SWITCHES {
            assert!(cmd.has_switch(switch), "missing switch {switch}");
        }
        assert_eq!(
            cmd.switch_value("js-flags"),
            Some("--max-old-space-size=192 --optimize-for-size")
        );
        assert_eq!(cmd.switch_value("disk-cache-size"), Some("16777216"));
        assert_eq!(cmd.switch_value("media-cache-size"), Some("8388608"));
        assert_eq!(cmd.switch_value("renderer-process-limit"), Some("2"));
        assert_eq!(
            cmd.switch_value("disable-features"),
            Some(DISABLED_CHROMIUM_FEATURES)
        );

        app.browser_process_handler()
            .on_schedule_message_pump_work(16);
        assert_eq!(waker.last_delay_ms(), 16);
        assert_eq!(waker.take_pending(), 1);
    }

    #[test]
    fn container_context_manager_isolates_persistent_and_ephemeral_sessions() {
        let root = unique_test_root("isolation");
        let shield = Arc::new(HeliosShield::new());
        let cfg = CefRuntimeConfig::new(root.clone());
        let bridge = CefBridge::new(cfg, shield).expect("bridge");

        let work = ContainerProfile::persistent("Work", "#2563EB");
        let personal = ContainerProfile::persistent("Personal", "#10B981");
        let ephemeral = ContainerProfile::ephemeral("Incognito", "#EF4444");

        bridge.ensure_container(&work).expect("work");
        bridge.ensure_container(&personal).expect("personal");
        bridge.ensure_container(&ephemeral).expect("ephemeral");

        let work_ctx = bridge.contexts().get(work.id).expect("work ctx");
        let personal_ctx = bridge.contexts().get(personal.id).expect("personal ctx");
        let eph_ctx = bridge.contexts().get(ephemeral.id).expect("eph ctx");

        // Distinct physical directories under <root>/containers/<uuid>
        assert_ne!(work_ctx.cache_path, personal_ctx.cache_path);
        let work_dir = work_ctx.cache_path.clone().expect("work dir");
        assert!(work_dir.starts_with(root.join("containers")));
        assert!(work_dir.is_dir());

        // Ephemeral container writes nothing to disk and uses empty cache_path
        assert!(eph_ctx.cache_path.is_none());
        assert_eq!(eph_ctx.cef_cache_path_str(), "");
        assert!(!eph_ctx.handler.prefs().persist_session_cookies);

        // Cannot destroy container while tabs are active
        let tab = Tab::new(SpaceId::new(), work.id, "https://github.com");
        let rect = ViewportRect {
            x: 248.0,
            y: 46.0,
            width: 800.0,
            height: 600.0,
            scale_factor: 1.0,
        };
        bridge.create_tab(&tab, rect).expect("create tab");
        assert!(matches!(
            bridge.destroy_container(work.id),
            Err(CoreError::ContainerInUse(id, 1)) if id == work.id
        ));

        // Closing the tab releases the context and allows physical directory cleanup
        bridge.close_tab(tab.id).expect("close tab");
        bridge.destroy_container(work.id).expect("destroy work");
        assert!(!work_dir.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn bridge_tracks_navigation_and_download_isolation() {
        let root = unique_test_root("nav");
        let shield = Arc::new(HeliosShield::new());
        let cfg = CefRuntimeConfig::new(root.clone());
        let bridge = CefBridge::new(cfg, shield).expect("bridge");

        let container = ContainerProfile::persistent("Test", "#3B82F6");
        bridge.ensure_container(&container).expect("container");

        let tab = Tab::new(SpaceId::new(), container.id, "https://example.com");
        let rect = ViewportRect {
            x: 248.0,
            y: 44.0,
            width: 800.0,
            height: 600.0,
            scale_factor: 1.0,
        };
        bridge.create_tab(&tab, rect).expect("create tab");
        bridge
            .navigate(tab.id, "https://rust-lang.org")
            .expect("navigate");
        bridge.go_back(tab.id).expect("go back");

        let events = bridge.drain_events();
        assert!(events.iter().any(|e| matches!(
            e,
            BrowserEvent::AddressChanged { tab_id, url }
                if *tab_id == tab.id && url == "https://example.com"
        )));

        let dl_handler = HeliosDownloadHandler::new(tab.id, container.id);
        let desc = dl_handler.tag_download("report.pdf", "https://example.com/report.pdf");
        assert_eq!(desc.container_id, container.id);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resource_request_handler_blocks_ads_redirects_and_service_workers_in_tid_io() {
        let root = unique_test_root("shield-io");
        let shield = Arc::new(HeliosShield::with_default_rules());
        let cfg = CefRuntimeConfig::new(root.clone());
        let bridge = CefBridge::new(cfg, Arc::clone(&shield)).expect("bridge");

        let container = ContainerProfile::persistent("Stream", "#8B5CF6");
        bridge.ensure_container(&container).expect("container");
        let ctx = bridge.contexts().get(container.id).expect("ctx");

        // 1. Frame/tab request interception
        let tab_id = TabId::new();
        let client = HeliosClient::new(
            tab_id,
            container.id,
            Arc::clone(&shield),
            bridge.event_tx.clone(),
        );
        let handler = client.get_resource_request_handler();

        let mut yt_ad = InterceptedRequest::new(
            "https://www.youtube.com/api/stats/ads?adformat=1",
            "https://www.youtube.com/watch?v=xyz",
            CefResourceType::Xhr,
        );
        assert_eq!(
            handler.on_before_resource_load(&mut yt_ad),
            CefReturnValue::Cancel
        );

        // 2. 302 redirect to tracker host is blocked
        let mut redirect_target = String::from("https://doubleclick.net/track?id=99");
        assert!(handler.on_resource_redirect(
            "https://news.example.com/",
            CefResourceType::Script,
            &mut redirect_target,
        ));
        assert!(redirect_target.is_empty());

        // 3. Service Worker interception via RequestContextHandler
        let sw_handler = ctx
            .handler
            .get_resource_request_handler(Some(bridge.event_tx.clone()));
        let mut sw_req = InterceptedRequest::new(
            "https://spclient.wg.spotify.com/ads/v1/track",
            "https://open.spotify.com/",
            CefResourceType::ServiceWorker,
        );
        assert_eq!(
            sw_handler.on_before_resource_load(&mut sw_req),
            CefReturnValue::Cancel
        );

        // 4. Verify ShieldBlocked events reached the bridge queue
        let events = bridge.drain_events();
        let blocked_count = events
            .iter()
            .filter(|e| matches!(e, BrowserEvent::ShieldBlocked { .. }))
            .count();
        assert_eq!(blocked_count, 3);

        // 5. IPC cosmetic + scriptlet injection into HeliosRenderProcessHandler
        let ipc_msg = bridge.build_cosmetic_ipc_for_navigation(
            tab_id,
            container.id,
            "https://www.youtube.com/watch?v=xyz",
        );
        let encoded = ipc_msg.to_json().expect("encode ipc");
        let render_handler = HeliosRenderProcessHandler::new();
        assert!(render_handler
            .on_process_message_received(IPC_CHANNEL_INJECT_COSMETIC, &encoded)
            .expect("consume ipc"));
        let js_bundle = render_handler
            .build_context_injection_script(tab_id)
            .expect("injection bundle");
        assert!(js_bundle.contains("adPlacements"));
        assert!(js_bundle.contains("helios-shield-css"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
