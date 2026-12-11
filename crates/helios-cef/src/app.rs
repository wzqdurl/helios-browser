use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};

use crate::ffi::{
    CefCommandLine, DEFAULT_JS_MAX_OLD_SPACE_MB, DISABLED_CHROMIUM_FEATURES, DISK_CACHE_SIZE_BYTES,
    MEDIA_CACHE_SIZE_BYTES, RENDERER_PROCESS_LIMIT, ZERO_TELEMETRY_SWITCHES,
};

/// Callback invoked by CEF's `OnScheduleMessagePumpWork` to wake the `iced`/`winit` event loop.
pub trait MessagePumpWaker: Send + Sync {
    fn schedule_work(&self, delay_ms: i64);
}

/// Default lock-free waker tracking scheduled pump requests for external event loops.
#[derive(Debug, Default)]
pub struct AtomicPumpWaker {
    pending_ticks: AtomicU64,
    last_delay_ms: AtomicI64,
}

impl AtomicPumpWaker {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn take_pending(&self) -> u64 {
        self.pending_ticks.swap(0, Ordering::AcqRel)
    }

    #[must_use]
    pub fn last_delay_ms(&self) -> i64 {
        self.last_delay_ms.load(Ordering::Acquire)
    }
}

impl MessagePumpWaker for AtomicPumpWaker {
    fn schedule_work(&self, delay_ms: i64) {
        self.last_delay_ms.store(delay_ms.max(0), Ordering::Release);
        self.pending_ticks.fetch_add(1, Ordering::AcqRel);
    }
}

/// Browser-process handler implementing `OnScheduleMessagePumpWork` for `external_message_pump = true`.
pub struct HeliosBrowserProcessHandler {
    waker: Arc<dyn MessagePumpWaker>,
}

impl HeliosBrowserProcessHandler {
    #[must_use]
    pub fn new(waker: Arc<dyn MessagePumpWaker>) -> Self {
        Self { waker }
    }

    /// Invoked by CEF whenever `cef_do_message_loop_work()` should be scheduled after `delay_ms`.
    pub fn on_schedule_message_pump_work(&self, delay_ms: i64) {
        tracing::trace!(delay_ms, "CEF scheduled external message pump work");
        self.waker.schedule_work(delay_ms);
    }
}

/// Top-level `CefApp` implementation applying zero-telemetry and low-RAM switches,
/// including configurable `--js-flags=--max-old-space-size=<MB>`.
pub struct HeliosApp {
    browser_process_handler: Arc<HeliosBrowserProcessHandler>,
    js_max_old_space_mb: AtomicU32,
}

impl HeliosApp {
    #[must_use]
    pub fn new(waker: Arc<dyn MessagePumpWaker>) -> Self {
        Self::with_js_heap_limit(waker, DEFAULT_JS_MAX_OLD_SPACE_MB)
    }

    #[must_use]
    pub fn with_js_heap_limit(waker: Arc<dyn MessagePumpWaker>, max_old_space_mb: u32) -> Self {
        Self {
            browser_process_handler: Arc::new(HeliosBrowserProcessHandler::new(waker)),
            js_max_old_space_mb: AtomicU32::new(max_old_space_mb.clamp(64, 4096)),
        }
    }

    pub fn set_js_heap_limit_mb(&self, max_old_space_mb: u32) {
        self.js_max_old_space_mb
            .store(max_old_space_mb.clamp(64, 4096), Ordering::Release);
    }

    #[must_use]
    pub fn js_heap_limit_mb(&self) -> u32 {
        self.js_max_old_space_mb.load(Ordering::Acquire)
    }

    /// Invoked by CEF during process startup to configure Chromium command-line switches.
    pub fn on_before_command_line_processing(
        &self,
        _process_type: Option<&str>,
        command_line: &mut CefCommandLine,
    ) {
        for switch in ZERO_TELEMETRY_SWITCHES {
            command_line.append_switch(switch);
        }

        let heap_mb = self.js_heap_limit_mb();
        command_line.append_switch_with_value(
            "js-flags",
            &format!("--max-old-space-size={heap_mb} --optimize-for-size"),
        );
        command_line.append_switch_with_value("disk-cache-size", DISK_CACHE_SIZE_BYTES);
        command_line.append_switch_with_value("media-cache-size", MEDIA_CACHE_SIZE_BYTES);
        command_line.append_switch_with_value("renderer-process-limit", RENDERER_PROCESS_LIMIT);
        command_line.append_switch_with_value("disable-features", DISABLED_CHROMIUM_FEATURES);
    }

    #[must_use]
    pub fn browser_process_handler(&self) -> &Arc<HeliosBrowserProcessHandler> {
        &self.browser_process_handler
    }
}
