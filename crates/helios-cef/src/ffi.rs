use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

/// Tracks whether the native `libcef` runtime was initialized via `cef_initialize`.
static CEF_NATIVE_INITIALIZED: AtomicBool = AtomicBool::new(false);

/// Zero-telemetry Chromium switches applied unconditionally in `OnBeforeCommandLineProcessing`.
pub const ZERO_TELEMETRY_SWITCHES: &[&str] = &[
    "disable-background-networking",
    "disable-domain-reliability",
    "disable-component-update",
    "no-pings",
    "disable-breakpad",
    "disable-crash-reporter",
    "disable-sync",
    "metrics-recording-only",
    // Aggressive RAM & feature pruning switches (Phase 2)
    "process-per-site",
    "enable-gpu-rasterization",
    "enable-zero-copy",
    "disable-speech-api",
    "disable-print-preview",
    "disable-translate",
    "disable-client-side-phishing-detection",
    "disable-default-apps",
    "disable-extensions-http-throttling",
    "no-first-run",
];

/// Disabled Chromium feature flags to cut background memory and network overhead.
pub const DISABLED_CHROMIUM_FEATURES: &str =
    "MediaRouter,OptimizationHints,Translate,AutofillServerCommunication,InterestFeedContentSuggestions";

/// Default V8 max old-space heap size per renderer process (MB) for extreme low-RAM footprint.
pub const DEFAULT_JS_MAX_OLD_SPACE_MB: u32 = 96;

/// Maximum on-disk HTTP cache size in bytes (16 MB).
pub const DISK_CACHE_SIZE_BYTES: &str = "16777216";

/// Maximum media cache size in bytes (8 MB).
pub const MEDIA_CACHE_SIZE_BYTES: &str = "8388608";

/// Hard cap on simultaneous Chromium renderer processes to keep RAM bounded.
pub const RENDERER_PROCESS_LIMIT: &str = "2";

/// Platform-native parent window handle for hosting CEF child views (`HWND` / `NSView`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawParentHandle {
    #[cfg(target_os = "windows")]
    WindowsHwnd(isize),
    #[cfg(target_os = "macos")]
    MacOsNsView(usize),
    None,
}

impl RawParentHandle {
    #[must_use]
    pub const fn as_raw_ptr(&self) -> *mut c_void {
        match *self {
            #[cfg(target_os = "windows")]
            Self::WindowsHwnd(hwnd) => hwnd as *mut c_void,
            #[cfg(target_os = "macos")]
            Self::MacOsNsView(view) => view as *mut c_void,
            Self::None => std::ptr::null_mut(),
        }
    }
}

/// Command-line switch accumulator mirroring `cef_command_line_t`.
#[derive(Debug, Default, Clone)]
pub struct CefCommandLine {
    switches: Vec<(String, Option<String>)>,
}

impl CefCommandLine {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn append_switch(&mut self, name: &str) {
        if !self.has_switch(name) {
            self.switches.push((name.to_string(), None));
        }
    }

    pub fn append_switch_with_value(&mut self, name: &str, value: &str) {
        if let Some((_, existing)) = self.switches.iter_mut().find(|(k, _)| k == name) {
            *existing = Some(value.to_string());
        } else {
            self.switches
                .push((name.to_string(), Some(value.to_string())));
        }
    }

    #[must_use]
    pub fn has_switch(&self, name: &str) -> bool {
        self.switches.iter().any(|(k, _)| k == name)
    }

    #[must_use]
    pub fn switch_value(&self, name: &str) -> Option<&str> {
        self.switches
            .iter()
            .find(|(k, _)| k == name)
            .and_then(|(_, v)| v.as_deref())
    }

    #[must_use]
    pub fn switches(&self) -> &[(String, Option<String>)] {
        &self.switches
    }
}

/// Returns `true` when compiled with the native CEF SDK binaries present under `target/cef/`.
#[must_use]
pub const fn is_cef_sdk_linked() -> bool {
    cfg!(has_cef_sdk)
}

#[cfg(has_cef_sdk)]
mod raw {
    use std::ffi::{c_int, c_void};

    unsafe extern "C" {
        pub fn cef_execute_process(
            args: *const c_void,
            application: *mut c_void,
            windows_sandbox_info: *mut c_void,
        ) -> c_int;

        pub fn cef_do_message_loop_work();
        pub fn cef_shutdown();
    }
}

/// Marks native CEF initialization state (used by lifecycle guards before calling raw FFI).
pub fn set_cef_native_initialized(initialized: bool) {
    CEF_NATIVE_INITIALIZED.store(initialized, Ordering::Release);
}

/// Returns `true` if `cef_initialize` has been executed in this process.
#[must_use]
pub fn is_cef_native_initialized() -> bool {
    CEF_NATIVE_INITIALIZED.load(Ordering::Acquire)
}

/// Executes a single iteration of CEF's message loop (invoked on `TID_UI` when
/// `external_message_pump = true`).
pub fn cef_do_message_loop_work() {
    #[cfg(has_cef_sdk)]
    {
        if is_cef_native_initialized() {
            // SAFETY: Invoked on the main UI thread after CEF initialization.
            unsafe { raw::cef_do_message_loop_work() };
        }
    }
}

/// Executes CEF subprocess entry logic inside `apps/helios-helper`.
/// Returns `>= 0` if this process was a CEF subprocess that has completed, or `-1` for the browser process.
pub fn cef_execute_helper_process() -> i32 {
    #[cfg(has_cef_sdk)]
    {
        // SAFETY: Passing null args/app delegates standard argv lookup to CEF on helper startup.
        unsafe { raw::cef_execute_process(std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut()) }
    }
    #[cfg(not(has_cef_sdk))]
    {
        0
    }
}

/// Shuts down CEF cleanly on application exit.
pub fn cef_shutdown() {
    #[cfg(has_cef_sdk)]
    {
        if CEF_NATIVE_INITIALIZED.swap(false, Ordering::AcqRel) {
            // SAFETY: Invoked once on the main UI thread after all CefBrowser instances are closed.
            unsafe { raw::cef_shutdown() };
        }
    }
}
