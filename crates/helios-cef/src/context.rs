use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, RwLock};

use helios_core::{BrowserEvent, ContainerId, ContainerProfile, CoreError};
use helios_shield::HeliosShield;

use crate::network::HeliosResourceRequestHandler;

/// Isolated preferences applied in `OnRequestContextInitialized` per container context,
/// including deterministic Fingerprint Profile parameters and per-profile Proxy URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerIsolationPrefs {
    pub webrtc_ip_handling_policy: &'static str,
    pub autofill_profile_enabled: bool,
    pub credentials_enable_service: bool,
    pub persist_session_cookies: bool,
    pub proxy_server: Option<String>,
    pub user_agent: String,
    pub platform: String,
    pub hardware_concurrency: u8,
    pub timezone: String,
    pub canvas_noise_seed: u64,
    pub audio_noise_seed: u64,
}

impl ContainerIsolationPrefs {
    #[must_use]
    pub fn for_profile(profile: &ContainerProfile) -> Self {
        let user_agent = profile
            .user_agent_override
            .clone()
            .unwrap_or_else(|| profile.fingerprint.user_agent.clone());
        Self {
            webrtc_ip_handling_policy: "disable_non_proxied_udp",
            autofill_profile_enabled: false,
            credentials_enable_service: false,
            persist_session_cookies: !profile.is_ephemeral,
            proxy_server: profile.proxy.cef_proxy_server().map(str::to_string),
            user_agent,
            platform: profile.fingerprint.platform.clone(),
            hardware_concurrency: profile.fingerprint.hardware_concurrency,
            timezone: profile.fingerprint.timezone.clone(),
            canvas_noise_seed: profile.fingerprint.canvas_noise_seed,
            audio_noise_seed: profile.fingerprint.audio_noise_seed,
        }
    }
}

/// RequestContextHandler bound to a specific `ContainerId` and `HeliosShield` so Service Workers,
/// prefetch, and background fetches inherit the container's isolation and adblock policy.
pub struct HeliosRequestContextHandler {
    container_id: ContainerId,
    shield: Arc<HeliosShield>,
    prefs: ContainerIsolationPrefs,
}

impl HeliosRequestContextHandler {
    #[must_use]
    pub fn new(profile: &ContainerProfile, shield: Arc<HeliosShield>) -> Self {
        Self {
            container_id: profile.id,
            shield,
            prefs: ContainerIsolationPrefs::for_profile(profile),
        }
    }

    #[must_use]
    pub const fn container_id(&self) -> ContainerId {
        self.container_id
    }

    #[must_use]
    pub fn shield(&self) -> &Arc<HeliosShield> {
        &self.shield
    }

    #[must_use]
    pub const fn prefs(&self) -> &ContainerIsolationPrefs {
        &self.prefs
    }

    /// Implements `CefRequestContextHandler::GetResourceRequestHandler` so Service Workers,
    /// prefetch, and background fetches are intercepted by `HeliosShield` inside this container.
    #[must_use]
    pub fn get_resource_request_handler(
        &self,
        event_tx: Option<Sender<BrowserEvent>>,
    ) -> HeliosResourceRequestHandler {
        HeliosResourceRequestHandler::new(None, self.container_id, Arc::clone(&self.shield), event_tx)
    }
}

/// Active `CefRequestContext` entry tracked by `ContainerContextManager`.
pub struct ContainerEntry {
    pub id: ContainerId,
    pub is_ephemeral: bool,
    /// `Some(<root_cache_path>/containers/<uuid>)` for persistent containers, `None` (`""`) for RAM-only.
    pub cache_path: Option<PathBuf>,
    pub handler: HeliosRequestContextHandler,
    active_tabs: AtomicUsize,
}

impl ContainerEntry {
    #[must_use]
    pub fn active_tab_count(&self) -> usize {
        self.active_tabs.load(Ordering::Acquire)
    }

    pub fn acquire_tab(&self) -> usize {
        self.active_tabs.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn release_tab(&self) -> usize {
        self.active_tabs
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                Some(current.saturating_sub(1))
            })
            .unwrap_or(0)
            .saturating_sub(1)
    }

    /// Returns the CEF `cache_path` string (`""` for ephemeral RAM-only contexts).
    #[must_use]
    pub fn cef_cache_path_str(&self) -> String {
        self.cache_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// Manages independent `CefRequestContext` instances under `<root_cache_path>/containers/<uuid>`
/// and RAM-only ephemeral contexts (`cache_path = ""`), guaranteeing uniqueness per `ContainerId`.
pub struct ContainerContextManager {
    root_cache_path: PathBuf,
    shield: Arc<HeliosShield>,
    contexts: RwLock<HashMap<ContainerId, Arc<ContainerEntry>>>,
}

impl ContainerContextManager {
    #[must_use]
    pub fn new(root_cache_path: PathBuf, shield: Arc<HeliosShield>) -> Self {
        Self {
            root_cache_path,
            shield,
            contexts: RwLock::new(HashMap::new()),
        }
    }

    #[must_use]
    pub fn root_cache_path(&self) -> &Path {
        &self.root_cache_path
    }

    /// Returns the existing isolated context for `profile.id`, or creates a new one.
    /// Guarantees that no two `CefRequestContext` instances ever share the same `cache_path`.
    pub fn get_or_create(&self, profile: &ContainerProfile) -> Result<Arc<ContainerEntry>, CoreError> {
        {
            let guard = self
                .contexts
                .read()
                .map_err(|_| CoreError::BrowserEngine(String::from("context map lock poisoned")))?;
            if let Some(existing) = guard.get(&profile.id) {
                return Ok(Arc::clone(existing));
            }
        }

        let cache_path = if profile.is_ephemeral {
            None
        } else {
            let dir_name = profile
                .storage_dir
                .clone()
                .unwrap_or_else(|| profile.id.as_uuid_string());
            let dir = self.root_cache_path.join("containers").join(dir_name);
            std::fs::create_dir_all(&dir).map_err(|err| {
                CoreError::BrowserEngine(format!(
                    "failed to create container cache dir {}: {err}",
                    dir.display()
                ))
            })?;
            Some(dir)
        };

        let handler = HeliosRequestContextHandler::new(profile, Arc::clone(&self.shield));
        let entry = Arc::new(ContainerEntry {
            id: profile.id,
            is_ephemeral: profile.is_ephemeral,
            cache_path,
            handler,
            active_tabs: AtomicUsize::new(0),
        });

        let mut guard = self
            .contexts
            .write()
            .map_err(|_| CoreError::BrowserEngine(String::from("context map lock poisoned")))?;
        // Double-check in case another caller raced before we took the write lock.
        if let Some(existing) = guard.get(&profile.id) {
            return Ok(Arc::clone(existing));
        }
        guard.insert(profile.id, Arc::clone(&entry));

        tracing::info!(
            container_id = %entry.id,
            ephemeral = entry.is_ephemeral,
            cache_path = %entry.cef_cache_path_str(),
            "Initialized isolated CefRequestContext"
        );
        Ok(entry)
    }

    #[must_use]
    pub fn get(&self, container_id: ContainerId) -> Option<Arc<ContainerEntry>> {
        self.contexts
            .read()
            .ok()
            .and_then(|guard| guard.get(&container_id).cloned())
    }

    /// Destroys a container context once `active_tabs == 0`, releasing the context handle
    /// before physically removing its `<root_cache_path>/containers/<uuid>` directory.
    pub fn destroy(&self, container_id: ContainerId) -> Result<(), CoreError> {
        let removed_entry = {
            let mut guard = self
                .contexts
                .write()
                .map_err(|_| CoreError::BrowserEngine(String::from("context map lock poisoned")))?;

            if let Some(entry) = guard.get(&container_id) {
                let active = entry.active_tab_count();
                if active > 0 {
                    return Err(CoreError::ContainerInUse(container_id, active));
                }
            }
            guard.remove(&container_id)
        };

        if let Some(entry) = removed_entry {
            let path_to_remove = entry.cache_path.clone();
            // Drop the Arc holding the RequestContext before deleting its directory on disk.
            drop(entry);

            if let Some(dir) = path_to_remove {
                if dir.exists() {
                    std::fs::remove_dir_all(&dir).map_err(|err| {
                        CoreError::BrowserEngine(format!(
                            "failed to remove container cache dir {}: {err}",
                            dir.display()
                        ))
                    })?;
                }
            }
            tracing::info!(container_id = %container_id, "Destroyed isolated CefRequestContext");
        }

        Ok(())
    }
}
