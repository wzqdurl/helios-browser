use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::bus::{
    BrowserCommand, BrowserEvent, EngineOutput, StorageCommand, UiCommand, UiEvent,
    normalize_user_input_with_engine,
};
use crate::error::CoreError;
use crate::lifecycle::TabSuspender;
use crate::model::{
    AppSettings, ContainerId, ContainerProfile, PaneId, Space, SpaceId, SplitNode, Tab, TabId,
    ViewportRect,
};
use crate::ports::{HistoryEntry, SessionSnapshot, ShieldRule};

pub const HELIOS_HOME_URL: &str = "helios://home";
const SPLIT_DIVIDER_PX: f32 = 4.0;

/// Deterministic browser state machine coordinating spaces, containers, tabs,
/// Split View trees, automatic tab suspension, settings, viewports, and Shield state.
#[derive(Debug, Clone)]
pub struct CoreEngine {
    spaces: Vec<Space>,
    containers: Vec<ContainerProfile>,
    tabs: Vec<Tab>,
    split_layouts: HashMap<SpaceId, SplitNode>,
    suspender: TabSuspender,
    settings: AppSettings,
    active_space_id: SpaceId,
    active_tab_id: Option<TabId>,
    viewport_bounds: ViewportRect,
    sidebar_collapsed: bool,
    global_blocked_count: u64,
    allowlisted_sites: HashSet<(Option<ContainerId>, String)>,
}

impl CoreEngine {
    /// Restores a previously persisted session snapshot, or seeds a default space if empty.
    #[must_use]
    pub fn from_session(snapshot: SessionSnapshot) -> (Self, EngineOutput) {
        if snapshot.spaces.is_empty() || snapshot.containers.is_empty() {
            return Self::with_default_space();
        }

        let viewport = default_viewport();
        let active_space_id = snapshot.spaces[0].id;
        let active_tab_id = snapshot
            .tabs
            .iter()
            .find(|t| t.space_id == active_space_id)
            .or_else(|| snapshot.tabs.first())
            .map(|t| t.id);

        let mut split_layouts: HashMap<SpaceId, SplitNode> =
            snapshot.split_layouts.into_iter().collect();
        for space in &snapshot.spaces {
            split_layouts.entry(space.id).or_insert_with(|| {
                let tab_for_space = snapshot
                    .tabs
                    .iter()
                    .find(|t| t.space_id == space.id)
                    .map(|t| t.id);
                SplitNode::leaf(tab_for_space)
            });
        }

        let timeout_ms = i64::from(snapshot.settings.suspend_timeout_minutes.max(1)) * 60_000;
        let mut suspender = TabSuspender::new(timeout_ms);
        let now = now_unix_ms();
        for tab in &snapshot.tabs {
            suspender.touch(tab.id, now);
        }

        let mut output = EngineOutput::default();
        for container in &snapshot.containers {
            output
                .browser_commands
                .push(BrowserCommand::EnsureContainer(container.clone()));
        }
        for tab in &snapshot.tabs {
            if !tab.is_suspended {
                output.browser_commands.push(BrowserCommand::CreateTab {
                    tab: tab.clone(),
                    viewport,
                });
            }
        }

        let mut allowlisted_sites = HashSet::new();
        for rule in &snapshot.shield_rules {
            if rule.allowlisted {
                allowlisted_sites.insert((rule.container_id, rule.domain.to_ascii_lowercase()));
            }
        }

        let engine = Self {
            spaces: snapshot.spaces,
            containers: snapshot.containers,
            tabs: snapshot.tabs,
            split_layouts,
            suspender,
            settings: snapshot.settings,
            active_space_id,
            active_tab_id,
            viewport_bounds: viewport,
            sidebar_collapsed: false,
            global_blocked_count: 0,
            allowlisted_sites,
        };

        let viewports = engine.compute_active_viewports();
        if !viewports.is_empty() {
            output
                .browser_commands
                .push(BrowserCommand::SyncViewports(viewports));
        }

        (engine, output)
    }

    /// Creates an engine seeded with a default persistent "Personal" container and space.
    #[must_use]
    pub fn with_default_space() -> (Self, EngineOutput) {
        let container = ContainerProfile::persistent("Personal", "#3B82F6");
        let space = Space::new("Personal", "globe", "#3B82F6", container.id, 0);
        let space_id = space.id;
        let viewport = default_viewport();

        let mut split_layouts = HashMap::new();
        split_layouts.insert(space_id, SplitNode::leaf(None));

        let mut engine = Self {
            spaces: vec![space.clone()],
            containers: vec![container.clone()],
            tabs: Vec::new(),
            split_layouts,
            suspender: TabSuspender::default(),
            settings: AppSettings::default(),
            active_space_id: space_id,
            active_tab_id: None,
            viewport_bounds: viewport,
            sidebar_collapsed: false,
            global_blocked_count: 0,
            allowlisted_sites: HashSet::new(),
        };

        let mut output = EngineOutput::default();
        output
            .browser_commands
            .push(BrowserCommand::EnsureContainer(container.clone()));
        output
            .storage_commands
            .push(StorageCommand::SaveContainer(container));
        output.storage_commands.push(StorageCommand::SaveSpace(space));

        if let Ok(tab_out) = engine.dispatch(UiCommand::CreateTab {
            space_id: Some(space_id),
            container_id: None,
            url: Some(String::from(HELIOS_HOME_URL)),
        }) {
            extend_output(&mut output, tab_out);
        }

        (engine, output)
    }

    /// Configures the automatic background tab suspension timeout (milliseconds).
    pub fn set_suspend_timeout_ms(&mut self, timeout_ms: i64) {
        self.suspender.set_inactivity_timeout_ms(timeout_ms);
    }

    /// Processes a `UiCommand` and returns the resulting browser, storage, and UI effects.
    pub fn dispatch(&mut self, command: UiCommand) -> Result<EngineOutput, CoreError> {
        let mut out = EngineOutput::default();

        match command {
            UiCommand::CreateSpace {
                name,
                color,
                is_ephemeral,
            } => {
                let container = if is_ephemeral {
                    ContainerProfile::ephemeral(name.clone(), color.clone())
                } else {
                    ContainerProfile::persistent(name.clone(), color.clone())
                };
                let sort_order = u32::try_from(self.spaces.len()).unwrap_or(u32::MAX);
                let space = Space::new(name, "layers", color, container.id, sort_order);
                let space_id = space.id;

                self.containers.push(container.clone());
                self.spaces.push(space.clone());
                self.split_layouts.insert(space_id, SplitNode::leaf(None));
                self.active_space_id = space_id;

                out.browser_commands
                    .push(BrowserCommand::EnsureContainer(container.clone()));
                if !container.is_ephemeral {
                    out.storage_commands
                        .push(StorageCommand::SaveContainer(container));
                    out.storage_commands
                        .push(StorageCommand::SaveSpace(space));
                }
                out.ui_events.push(UiEvent::SpaceCreated(space_id));
                out.ui_events.push(UiEvent::ActiveSpaceChanged(space_id));

                let tab_out = self.dispatch(UiCommand::CreateTab {
                    space_id: Some(space_id),
                    container_id: None,
                    url: Some(String::from(HELIOS_HOME_URL)),
                })?;
                extend_output(&mut out, tab_out);
            }

            UiCommand::SelectSpace(space_id) => {
                if !self.spaces.iter().any(|s| s.id == space_id) {
                    return Err(CoreError::SpaceNotFound(space_id));
                }
                self.active_space_id = space_id;
                out.ui_events.push(UiEvent::ActiveSpaceChanged(space_id));

                let next_tab = self
                    .split_layouts
                    .get(&space_id)
                    .and_then(|node| node.visible_tab_ids().into_iter().next())
                    .or_else(|| {
                        self.tabs
                            .iter()
                            .find(|t| t.space_id == space_id)
                            .map(|t| t.id)
                    });
                self.active_tab_id = next_tab;
                if let Some(tid) = next_tab {
                    self.wake_if_suspended(tid, &mut out);
                }
                out.ui_events.push(UiEvent::ActiveTabChanged(next_tab));
                out.browser_commands
                    .push(BrowserCommand::SyncViewports(self.compute_active_viewports()));
            }

            UiCommand::RenameSpace { space_id, name } => {
                let clean = name.trim();
                if clean.is_empty() {
                    return Ok(out);
                }
                let space = self
                    .spaces
                    .iter_mut()
                    .find(|s| s.id == space_id)
                    .ok_or(CoreError::SpaceNotFound(space_id))?;
                space.name = clean.to_string();
                let updated = space.clone();
                let is_ephemeral = self
                    .containers
                    .iter()
                    .find(|c| c.id == updated.default_container_id)
                    .is_some_and(|c| c.is_ephemeral);
                if !is_ephemeral {
                    out.storage_commands.push(StorageCommand::SaveSpace(updated));
                }
            }

            UiCommand::DeleteSpace(space_id) => {
                if self.spaces.len() <= 1 {
                    return Ok(out);
                }
                let pos = self
                    .spaces
                    .iter()
                    .position(|s| s.id == space_id)
                    .ok_or(CoreError::SpaceNotFound(space_id))?;

                let removed_space = self.spaces.remove(pos);
                self.split_layouts.remove(&space_id);

                let tab_ids: Vec<TabId> = self
                    .tabs
                    .iter()
                    .filter(|t| t.space_id == space_id)
                    .map(|t| t.id)
                    .collect();

                for tid in tab_ids {
                    self.tabs.retain(|t| t.id != tid);
                    self.suspender.remove(tid);
                    out.browser_commands.push(BrowserCommand::CloseTab(tid));
                    out.storage_commands.push(StorageCommand::DeleteTab(tid));
                    out.ui_events.push(UiEvent::TabClosed(tid));
                }

                out.storage_commands
                    .push(StorageCommand::DeleteSpace(space_id));
                out.storage_commands
                    .push(StorageCommand::DeleteContainer(removed_space.default_container_id));
                out.ui_events.push(UiEvent::SpaceDeleted(space_id));

                if self.active_space_id == space_id {
                    let fallback_space_id = self.spaces[0].id;
                    let switched = self.dispatch(UiCommand::SelectSpace(fallback_space_id))?;
                    extend_output(&mut out, switched);
                }
            }

            UiCommand::CreateTab {
                space_id,
                container_id,
                url,
            } => {
                let target_space_id = space_id.unwrap_or(self.active_space_id);
                let space = self
                    .spaces
                    .iter()
                    .find(|s| s.id == target_space_id)
                    .ok_or(CoreError::SpaceNotFound(target_space_id))?;

                let target_container_id = container_id.unwrap_or(space.default_container_id);
                let is_ephemeral = self
                    .containers
                    .iter()
                    .find(|c| c.id == target_container_id)
                    .ok_or(CoreError::ContainerNotFound(target_container_id))?
                    .is_ephemeral;

                let normalized_url = match url {
                    Some(raw) => normalize_user_input_with_engine(&raw, self.settings.search_engine),
                    None => String::from(HELIOS_HOME_URL),
                };

                let tab = Tab::new(target_space_id, target_container_id, normalized_url);
                let tab_id = tab.id;
                let prev_active = self.active_tab_id;
                self.tabs.push(tab.clone());
                self.suspender.touch(tab_id, now_unix_ms());
                self.active_space_id = target_space_id;
                self.active_tab_id = Some(tab_id);

                // Bind the new tab into the currently focused pane (or first pane of the target space).
                let layout = self
                    .split_layouts
                    .entry(target_space_id)
                    .or_insert_with(|| SplitNode::leaf(Some(tab_id)));
                let target_pane = prev_active
                    .and_then(|pid_tab| layout.pane_for_tab(pid_tab))
                    .unwrap_or_else(|| layout.first_pane_id());
                layout.assign_tab(target_pane, Some(tab_id));

                let viewports = self.compute_active_viewports();
                let tab_rect = viewports
                    .iter()
                    .find(|(id, _)| *id == tab_id)
                    .map(|(_, r)| *r)
                    .unwrap_or(self.viewport_bounds);

                out.browser_commands.push(BrowserCommand::CreateTab {
                    tab: tab.clone(),
                    viewport: tab_rect,
                });
                out.browser_commands
                    .push(BrowserCommand::SyncViewports(viewports));
                if !is_ephemeral {
                    out.storage_commands.push(StorageCommand::SaveTab(tab));
                    if let Some(saved_layout) = self.split_layouts.get(&target_space_id) {
                        out.storage_commands.push(StorageCommand::SaveSplitLayout {
                            space_id: target_space_id,
                            layout: saved_layout.clone(),
                        });
                    }
                }
                out.ui_events.push(UiEvent::TabCreated(tab_id));
                out.ui_events.push(UiEvent::ActiveTabChanged(Some(tab_id)));
            }

            UiCommand::CloseTab(tab_id) => {
                let idx = self
                    .tabs
                    .iter()
                    .position(|t| t.id == tab_id)
                    .ok_or(CoreError::TabNotFound(tab_id))?;

                let removed = self.tabs.remove(idx);
                self.suspender.remove(tab_id);
                out.browser_commands.push(BrowserCommand::CloseTab(tab_id));
                out.storage_commands.push(StorageCommand::DeleteTab(tab_id));
                out.ui_events.push(UiEvent::TabClosed(tab_id));

                let next_in_space = self
                    .tabs
                    .iter()
                    .find(|t| t.space_id == removed.space_id)
                    .map(|t| t.id);

                // Clean up any split-pane references to the closed tab.
                if let Some(layout) = self.split_layouts.get_mut(&removed.space_id) {
                    if let Some(pane_id) = layout.pane_for_tab(tab_id) {
                        if layout.pane_ids().len() > 1 {
                            if let Ok(Some(collapsed)) = layout.clone().remove_pane(pane_id) {
                                *layout = collapsed;
                            }
                        } else {
                            layout.assign_tab(pane_id, next_in_space);
                        }
                    }
                }

                if self.active_tab_id == Some(tab_id) {
                    let next_active = next_in_space
                        .or_else(|| self.tabs.get(idx.min(self.tabs.len().saturating_sub(1))).map(|t| t.id));
                    self.active_tab_id = next_active;
                    if let Some(nid) = next_active {
                        self.wake_if_suspended(nid, &mut out);
                    }
                    out.ui_events.push(UiEvent::ActiveTabChanged(next_active));
                }

                out.browser_commands
                    .push(BrowserCommand::SyncViewports(self.compute_active_viewports()));
            }

            UiCommand::SelectTab(tab_id) => {
                let tab_space = self
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .ok_or(CoreError::TabNotFound(tab_id))?
                    .space_id;

                let prev_active = self.active_tab_id;
                self.active_space_id = tab_space;
                self.active_tab_id = Some(tab_id);
                self.suspender.touch(tab_id, now_unix_ms());

                // If the tab isn't already displayed in a pane of this space, mount it in the focused pane.
                let layout = self
                    .split_layouts
                    .entry(tab_space)
                    .or_insert_with(|| SplitNode::leaf(Some(tab_id)));
                if layout.pane_for_tab(tab_id).is_none() {
                    let target_pane = prev_active
                        .and_then(|pid_tab| layout.pane_for_tab(pid_tab))
                        .unwrap_or_else(|| layout.first_pane_id());
                    layout.assign_tab(target_pane, Some(tab_id));
                }

                self.wake_if_suspended(tab_id, &mut out);
                out.browser_commands
                    .push(BrowserCommand::SyncViewports(self.compute_active_viewports()));
                out.ui_events.push(UiEvent::ActiveTabChanged(Some(tab_id)));
            }

            UiCommand::SplitActiveTab {
                direction,
                target_tab_id,
            } => {
                let space_id = self.active_space_id;
                let second_tab_id = match target_tab_id {
                    Some(existing_id) => {
                        self.ensure_tab_exists(existing_id)?;
                        self.wake_if_suspended(existing_id, &mut out);
                        existing_id
                    }
                    None => {
                        let space = self
                            .spaces
                            .iter()
                            .find(|s| s.id == space_id)
                            .ok_or(CoreError::SpaceNotFound(space_id))?;
                        let cid = space.default_container_id;
                        let is_ephemeral = self
                            .containers
                            .iter()
                            .find(|c| c.id == cid)
                            .is_some_and(|c| c.is_ephemeral);

                        let new_tab = Tab::new(space_id, cid, HELIOS_HOME_URL);
                        let new_id = new_tab.id;
                        self.tabs.push(new_tab.clone());
                        self.suspender.touch(new_id, now_unix_ms());

                        out.browser_commands.push(BrowserCommand::CreateTab {
                            tab: new_tab.clone(),
                            viewport: self.viewport_bounds,
                        });
                        if !is_ephemeral {
                            out.storage_commands.push(StorageCommand::SaveTab(new_tab));
                        }
                        out.ui_events.push(UiEvent::TabCreated(new_id));
                        new_id
                    }
                };

                let active_tab = self.active_tab_id;
                let layout = self
                    .split_layouts
                    .entry(space_id)
                    .or_insert_with(|| SplitNode::leaf(active_tab));
                let target_pane = active_tab
                    .and_then(|tid| layout.pane_for_tab(tid))
                    .unwrap_or_else(|| layout.first_pane_id());

                layout.split_pane(target_pane, direction, 0.5, Some(second_tab_id))?;
                let saved_layout = layout.clone();

                let is_ephemeral_space = self.active_container().is_some_and(|c| c.is_ephemeral);
                if !is_ephemeral_space {
                    out.storage_commands.push(StorageCommand::SaveSplitLayout {
                        space_id,
                        layout: saved_layout,
                    });
                }

                out.browser_commands
                    .push(BrowserCommand::SyncViewports(self.compute_active_viewports()));
                out.ui_events.push(UiEvent::SplitLayoutChanged { space_id });
            }

            UiCommand::ResizeSplit { ratio } => {
                let space_id = self.active_space_id;
                if let Some(layout) = self.split_layouts.get_mut(&space_id) {
                    layout.set_root_ratio(ratio)?;
                    let saved = layout.clone();
                    let is_ephemeral = self.active_container().is_some_and(|c| c.is_ephemeral);
                    if !is_ephemeral {
                        out.storage_commands.push(StorageCommand::SaveSplitLayout {
                            space_id,
                            layout: saved,
                        });
                    }
                    out.browser_commands
                        .push(BrowserCommand::SyncViewports(self.compute_active_viewports()));
                    out.ui_events.push(UiEvent::SplitLayoutChanged { space_id });
                }
            }

            UiCommand::CloseSplitPane(pane_id) => {
                let space_id = self.active_space_id;
                if let Some(existing) = self.split_layouts.get(&space_id).cloned() {
                    if existing.pane_ids().len() > 1 {
                        if let Some(collapsed) = existing.remove_pane(pane_id)? {
                            let new_active = collapsed.visible_tab_ids().into_iter().next();
                            self.split_layouts.insert(space_id, collapsed.clone());
                            if let Some(tid) = new_active {
                                self.active_tab_id = Some(tid);
                                out.ui_events.push(UiEvent::ActiveTabChanged(Some(tid)));
                            }
                            let is_ephemeral =
                                self.active_container().is_some_and(|c| c.is_ephemeral);
                            if !is_ephemeral {
                                out.storage_commands.push(StorageCommand::SaveSplitLayout {
                                    space_id,
                                    layout: collapsed,
                                });
                            }
                            out.browser_commands
                                .push(BrowserCommand::SyncViewports(self.compute_active_viewports()));
                            out.ui_events.push(UiEvent::SplitLayoutChanged { space_id });
                        }
                    }
                }
            }

            UiCommand::SuspendInactiveTabs { now_unix_ms } => {
                let visible_tabs = self.visible_tab_ids_in_active_space();
                let candidates =
                    self.suspender
                        .collect_candidates(&self.tabs, &visible_tabs, now_unix_ms);

                for tid in candidates {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tid) {
                        tab.is_suspended = true;
                        let snap = tab.clone();
                        let is_ephemeral = self
                            .containers
                            .iter()
                            .find(|c| c.id == snap.container_id)
                            .is_some_and(|c| c.is_ephemeral);
                        out.browser_commands.push(BrowserCommand::SuspendTab(tid));
                        if !is_ephemeral {
                            out.storage_commands.push(StorageCommand::SaveTab(snap));
                        }
                        out.ui_events.push(UiEvent::TabSuspended(tid));
                    }
                }
            }

            UiCommand::UpdateSettings(mut new_settings) => {
                new_settings.glass_opacity = new_settings.glass_opacity.clamp(0.35, 0.95);
                new_settings.max_js_heap_mb = new_settings.max_js_heap_mb.clamp(64, 4096);
                let timeout_ms = i64::from(new_settings.suspend_timeout_seconds) * 1_000;
                self.suspender.set_inactivity_timeout_ms(timeout_ms);
                self.settings = new_settings.clone();
                out.storage_commands
                    .push(StorageCommand::SaveSettings(new_settings));
                out.ui_events.push(UiEvent::SettingsUpdated);
            }

            UiCommand::Navigate { tab_id, input } => {
                let normalized = normalize_user_input_with_engine(&input, self.settings.search_engine);
                self.suspender.touch(tab_id, now_unix_ms());
                let (tab_snapshot, is_ephemeral) = {
                    let tab = self
                        .tabs
                        .iter_mut()
                        .find(|t| t.id == tab_id)
                        .ok_or(CoreError::TabNotFound(tab_id))?;

                    tab.navigation.update_url(normalized.clone());
                    tab.navigation.is_loading = true;
                    let cid = tab.container_id;
                    let eph = self
                        .containers
                        .iter()
                        .find(|c| c.id == cid)
                        .is_some_and(|c| c.is_ephemeral);
                    (tab.clone(), eph)
                };

                out.browser_commands.push(BrowserCommand::Navigate {
                    tab_id,
                    url: normalized.clone(),
                });
                if !is_ephemeral {
                    let visited_at = now_unix_ms();
                    out.storage_commands
                        .push(StorageCommand::SaveTab(tab_snapshot.clone()));
                    out.storage_commands
                        .push(StorageCommand::RecordHistory(HistoryEntry {
                            url: normalized.clone(),
                            title: tab_snapshot.navigation.title.clone(),
                            container_id: tab_snapshot.container_id,
                            visited_at_unix_ms: visited_at,
                        }));
                    if let Some(domain) = extract_url_host(&normalized) {
                        let friendly_title = if tab_snapshot.navigation.title.is_empty()
                            || tab_snapshot.navigation.title == normalized
                        {
                            domain
                                .strip_prefix("www.")
                                .unwrap_or(&domain)
                                .split('.')
                                .next()
                                .unwrap_or(&domain)
                                .to_string()
                        } else {
                            tab_snapshot.navigation.title.clone()
                        };
                        out.storage_commands.push(StorageCommand::UpsertSiteVisit {
                            domain,
                            url: normalized,
                            title: friendly_title,
                            visited_at_unix_ms: visited_at,
                        });
                    }
                }
                out.ui_events.push(UiEvent::NavigationUpdated {
                    tab_id,
                    navigation: tab_snapshot.navigation,
                });
            }

            UiCommand::GoBack(tab_id) => {
                self.ensure_tab_exists(tab_id)?;
                out.browser_commands.push(BrowserCommand::GoBack(tab_id));
            }

            UiCommand::GoForward(tab_id) => {
                self.ensure_tab_exists(tab_id)?;
                out.browser_commands.push(BrowserCommand::GoForward(tab_id));
            }

            UiCommand::Reload {
                tab_id,
                ignore_cache,
            } => {
                self.ensure_tab_exists(tab_id)?;
                out.browser_commands.push(BrowserCommand::Reload {
                    tab_id,
                    ignore_cache,
                });
            }

            UiCommand::SyncViewportBounds(bounds) => {
                self.viewport_bounds = bounds;
                let viewports = self.compute_active_viewports();
                if !viewports.is_empty() {
                    out.browser_commands
                        .push(BrowserCommand::SyncViewports(viewports));
                }
            }

            UiCommand::OpenDevTools(tab_id) => {
                self.ensure_tab_exists(tab_id)?;
                out.browser_commands
                    .push(BrowserCommand::OpenDevTools(tab_id));
            }

            UiCommand::ToggleSidebar => {
                self.sidebar_collapsed = !self.sidebar_collapsed;
                out.ui_events.push(UiEvent::SidebarToggled {
                    collapsed: self.sidebar_collapsed,
                });
            }

            UiCommand::ToggleShieldForActiveSite => {
                if let Some(tab) = self.active_tab().cloned() {
                    if let Some(domain) = extract_url_host(&tab.navigation.url) {
                        let key = (Some(tab.container_id), domain.clone());
                        let now_paused = if self.allowlisted_sites.contains(&key) {
                            self.allowlisted_sites.remove(&key);
                            false
                        } else {
                            self.allowlisted_sites.insert(key);
                            true
                        };

                        let is_ephemeral = self
                            .containers
                            .iter()
                            .find(|c| c.id == tab.container_id)
                            .is_some_and(|c| c.is_ephemeral);

                        if !is_ephemeral {
                            out.storage_commands
                                .push(StorageCommand::SaveShieldRule(ShieldRule {
                                    container_id: Some(tab.container_id),
                                    domain: domain.clone(),
                                    allowlisted: now_paused,
                                }));
                        }

                        out.ui_events.push(UiEvent::ShieldSiteToggled {
                            container_id: tab.container_id,
                            domain,
                            paused: now_paused,
                        });
                        out.browser_commands.push(BrowserCommand::Reload {
                            tab_id: tab.id,
                            ignore_cache: false,
                        });
                    }
                }
            }

            UiCommand::BrowserCallback(event) => {
                self.apply_browser_event(event, &mut out)?;
            }
        }

        Ok(out)
    }

    fn wake_if_suspended(&mut self, tab_id: TabId, out: &mut EngineOutput) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        if !tab.is_suspended {
            return;
        }
        tab.is_suspended = false;
        let restored = tab.clone();
        self.suspender.touch(tab_id, now_unix_ms());

        let is_ephemeral = self
            .containers
            .iter()
            .find(|c| c.id == restored.container_id)
            .is_some_and(|c| c.is_ephemeral);

        out.browser_commands.push(BrowserCommand::CreateTab {
            tab: restored.clone(),
            viewport: self.viewport_bounds,
        });
        if !is_ephemeral {
            out.storage_commands.push(StorageCommand::SaveTab(restored));
        }
        out.ui_events.push(UiEvent::TabRestored(tab_id));
    }

    fn apply_browser_event(
        &mut self,
        event: BrowserEvent,
        out: &mut EngineOutput,
    ) -> Result<(), CoreError> {
        match event {
            BrowserEvent::TitleChanged { tab_id, title } => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.navigation.title = title;
                    let snapshot = tab.clone();
                    let is_ephemeral = self
                        .containers
                        .iter()
                        .find(|c| c.id == snapshot.container_id)
                        .is_some_and(|c| c.is_ephemeral);
                    if !is_ephemeral {
                        out.storage_commands
                            .push(StorageCommand::SaveTab(snapshot.clone()));
                    }
                    out.ui_events.push(UiEvent::NavigationUpdated {
                        tab_id,
                        navigation: snapshot.navigation,
                    });
                }
            }
            BrowserEvent::AddressChanged { tab_id, url } => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.navigation.update_url(url);
                    let snapshot = tab.clone();
                    let is_ephemeral = self
                        .containers
                        .iter()
                        .find(|c| c.id == snapshot.container_id)
                        .is_some_and(|c| c.is_ephemeral);
                    if !is_ephemeral {
                        out.storage_commands
                            .push(StorageCommand::SaveTab(snapshot.clone()));
                    }
                    out.ui_events.push(UiEvent::NavigationUpdated {
                        tab_id,
                        navigation: snapshot.navigation,
                    });
                }
            }
            BrowserEvent::FaviconUrlChanged {
                tab_id,
                favicon_url,
            } => {
                if let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) {
                    if let Some(domain) = extract_url_host(&tab.navigation.url) {
                        out.ui_events.push(UiEvent::FaviconUrlUpdated {
                            tab_id,
                            domain,
                            favicon_url,
                        });
                    }
                }
            }
            BrowserEvent::LoadingStateChanged {
                tab_id,
                is_loading,
                can_go_back,
                can_go_forward,
            } => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.navigation.is_loading = is_loading;
                    tab.navigation.can_go_back = can_go_back;
                    tab.navigation.can_go_forward = can_go_forward;
                    out.ui_events.push(UiEvent::NavigationUpdated {
                        tab_id,
                        navigation: tab.navigation.clone(),
                    });
                }
            }
            BrowserEvent::PopupRequested {
                source_tab_id,
                container_id,
                target_url,
            } => {
                let space_id = self
                    .tabs
                    .iter()
                    .find(|t| t.id == source_tab_id)
                    .map(|t| t.space_id)
                    .unwrap_or(self.active_space_id);

                let created = self.dispatch(UiCommand::CreateTab {
                    space_id: Some(space_id),
                    container_id: Some(container_id),
                    url: Some(target_url),
                })?;
                extend_output(out, created);
            }
            BrowserEvent::BrowserClosed { tab_id } => {
                if self.tabs.iter().any(|t| t.id == tab_id) {
                    let closed = self.dispatch(UiCommand::CloseTab(tab_id))?;
                    extend_output(out, closed);
                }
            }
            BrowserEvent::ShieldBlocked { tab_id, .. } => {
                self.global_blocked_count = self.global_blocked_count.saturating_add(1);
                let mut tab_count = 0;
                if let Some(tid) = tab_id {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tid) {
                        tab.blocked_count = tab.blocked_count.saturating_add(1);
                        tab_count = tab.blocked_count;
                    }
                }
                out.ui_events.push(UiEvent::ShieldBlocked {
                    tab_id,
                    tab_count,
                    global_count: self.global_blocked_count,
                });
            }
        }
        Ok(())
    }

    fn ensure_tab_exists(&self, tab_id: TabId) -> Result<(), CoreError> {
        if self.tabs.iter().any(|t| t.id == tab_id) {
            Ok(())
        } else {
            Err(CoreError::TabNotFound(tab_id))
        }
    }

    /// Computes exact `(TabId, ViewportRect)` pairs for all visible panes in the active Space's Split View.
    #[must_use]
    pub fn compute_active_viewports(&self) -> Vec<(TabId, ViewportRect)> {
        if let Some(layout) = self.split_layouts.get(&self.active_space_id) {
            let rects: Vec<(TabId, ViewportRect)> = layout
                .compute_rects(self.viewport_bounds, SPLIT_DIVIDER_PX)
                .into_iter()
                .filter_map(|(_, maybe_tab, rect)| maybe_tab.map(|tid| (tid, rect)))
                .collect();
            if !rects.is_empty() {
                return rects;
            }
        }
        self.active_tab_id
            .map(|tid| vec![(tid, self.viewport_bounds)])
            .unwrap_or_default()
    }

    /// Computes `(PaneId, Option<TabId>, ViewportRect)` for rendering the Split View UI.
    #[must_use]
    pub fn active_split_panes(&self) -> Vec<(PaneId, Option<TabId>, ViewportRect)> {
        if let Some(layout) = self.split_layouts.get(&self.active_space_id) {
            return layout.compute_rects(self.viewport_bounds, SPLIT_DIVIDER_PX);
        }
        Vec::new()
    }

    #[must_use]
    pub fn active_split_ratio(&self) -> Option<f32> {
        match self.split_layouts.get(&self.active_space_id) {
            Some(SplitNode::Branch { ratio, .. }) => Some(*ratio),
            _ => None,
        }
    }

    fn visible_tab_ids_in_active_space(&self) -> Vec<TabId> {
        self.split_layouts
            .get(&self.active_space_id)
            .map(SplitNode::visible_tab_ids)
            .unwrap_or_else(|| self.active_tab_id.into_iter().collect())
    }

    #[must_use]
    pub fn spaces(&self) -> &[Space] {
        &self.spaces
    }

    #[must_use]
    pub fn containers(&self) -> &[ContainerProfile] {
        &self.containers
    }

    #[must_use]
    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    #[must_use]
    pub fn tab_by_id(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    #[must_use]
    pub fn tabs_in_active_space(&self) -> Vec<&Tab> {
        self.tabs
            .iter()
            .filter(|t| t.space_id == self.active_space_id)
            .collect()
    }

    #[must_use]
    pub fn active_space_id(&self) -> SpaceId {
        self.active_space_id
    }

    #[must_use]
    pub fn active_tab_id(&self) -> Option<TabId> {
        self.active_tab_id
    }

    #[must_use]
    pub fn active_tab(&self) -> Option<&Tab> {
        let id = self.active_tab_id?;
        self.tabs.iter().find(|t| t.id == id)
    }

    #[must_use]
    pub fn active_container(&self) -> Option<&ContainerProfile> {
        let container_id = self
            .active_tab()
            .map(|t| t.container_id)
            .or_else(|| {
                self.spaces
                    .iter()
                    .find(|s| s.id == self.active_space_id)
                    .map(|s| s.default_container_id)
            })?;
        self.containers.iter().find(|c| c.id == container_id)
    }

    #[must_use]
    pub fn container_by_id(&self, id: ContainerId) -> Option<&ContainerProfile> {
        self.containers.iter().find(|c| c.id == id)
    }

    #[must_use]
    pub const fn viewport_bounds(&self) -> ViewportRect {
        self.viewport_bounds
    }

    #[must_use]
    pub const fn is_sidebar_collapsed(&self) -> bool {
        self.sidebar_collapsed
    }

    #[must_use]
    pub const fn global_blocked_count(&self) -> u64 {
        self.global_blocked_count
    }

    #[must_use]
    pub const fn settings(&self) -> &AppSettings {
        &self.settings
    }

    #[must_use]
    pub fn active_site_domain(&self) -> Option<String> {
        let tab = self.active_tab()?;
        extract_url_host(&tab.navigation.url)
    }

    #[must_use]
    pub fn is_active_site_shield_paused(&self) -> bool {
        let Some(tab) = self.active_tab() else {
            return false;
        };
        let Some(domain) = extract_url_host(&tab.navigation.url) else {
            return false;
        };
        self.allowlisted_sites
            .contains(&(Some(tab.container_id), domain.clone()))
            || self.allowlisted_sites.contains(&(None, domain))
    }
}

fn extract_url_host(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    let host_port = without_scheme.split('/').next()?;
    let host = host_port.split(':').next()?.trim().to_ascii_lowercase();
    if host.is_empty() { None } else { Some(host) }
}

fn default_viewport() -> ViewportRect {
    ViewportRect {
        x: 248.0,
        y: 46.0,
        width: 1032.0,
        height: 754.0,
        scale_factor: 1.0,
    }
}

fn extend_output(target: &mut EngineOutput, other: EngineOutput) {
    target.browser_commands.extend(other.browser_commands);
    target.storage_commands.extend(other.storage_commands);
    target.ui_events.extend(other.ui_events);
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SplitDirection;

    #[test]
    fn default_engine_seeds_container_space_and_initial_tab() {
        let (engine, init_out) = CoreEngine::with_default_space();
        assert_eq!(engine.spaces().len(), 1);
        assert_eq!(engine.containers().len(), 1);
        assert_eq!(engine.tabs().len(), 1);
        assert!(engine.active_tab_id().is_some());
        assert!(init_out
            .browser_commands
            .iter()
            .any(|c| matches!(c, BrowserCommand::EnsureContainer(_))));
        assert!(init_out
            .storage_commands
            .iter()
            .any(|c| matches!(c, StorageCommand::SaveSpace(_))));
    }

    #[test]
    fn split_view_mounts_two_different_containers_side_by_side_and_resizes() {
        let (mut engine, _) = CoreEngine::with_default_space();
        let personal_space = engine.active_space_id();
        let personal_tab = engine.active_tab_id().expect("personal tab");
        let personal_container = engine.active_tab().expect("tab").container_id;

        // Create second space with its own isolated container
        engine
            .dispatch(UiCommand::CreateSpace {
                name: String::from("Work"),
                color: String::from("#10B981"),
                is_ephemeral: false,
            })
            .expect("work space");
        let work_tab = engine.active_tab_id().expect("work tab");
        let work_container = engine.active_tab().expect("work tab").container_id;
        assert_ne!(personal_container, work_container);

        // Switch back to Personal and split vertically with Work's tab side-by-side
        engine
            .dispatch(UiCommand::SelectSpace(personal_space))
            .expect("select personal");
        let split_out = engine
            .dispatch(UiCommand::SplitActiveTab {
                direction: SplitDirection::Vertical,
                target_tab_id: Some(work_tab),
            })
            .expect("split");

        let viewports = engine.compute_active_viewports();
        assert_eq!(viewports.len(), 2);
        assert_eq!(viewports[0].0, personal_tab);
        assert_eq!(viewports[1].0, work_tab);
        assert!(viewports[1].1.x > viewports[0].1.x);
        assert!(split_out
            .storage_commands
            .iter()
            .any(|c| matches!(c, StorageCommand::SaveSplitLayout { .. })));

        // Resize divider to 0.7 / 0.3
        engine
            .dispatch(UiCommand::ResizeSplit { ratio: 0.7 })
            .expect("resize");
        let resized = engine.compute_active_viewports();
        assert!(resized[0].1.width > resized[1].1.width);

        // Close second pane and verify collapse
        let panes = engine.active_split_panes();
        engine
            .dispatch(UiCommand::CloseSplitPane(panes[1].0))
            .expect("close pane");
        assert_eq!(engine.compute_active_viewports().len(), 1);
    }

    #[test]
    fn tab_suspender_unloads_idle_tab_and_restores_in_same_container() {
        let (mut engine, _) = CoreEngine::with_default_space();
        engine.set_suspend_timeout_ms(10_000);
        let first_tab = engine.active_tab_id().expect("first tab");
        let first_container = engine.active_tab().expect("tab").container_id;

        engine
            .dispatch(UiCommand::CreateTab {
                space_id: None,
                container_id: None,
                url: Some(String::from("https://active.example.com")),
            })
            .expect("second tab");

        // Trigger suspension far in the future -> first_tab is backgrounded and idle
        let suspend_out = engine
            .dispatch(UiCommand::SuspendInactiveTabs {
                now_unix_ms: now_unix_ms() + 60_000,
            })
            .expect("suspend");
        assert!(suspend_out
            .browser_commands
            .contains(&BrowserCommand::SuspendTab(first_tab)));
        assert!(engine.tab_by_id(first_tab).expect("tab").is_suspended);

        // Selecting the suspended tab wakes it transparently in its original ContainerId
        let restore_out = engine
            .dispatch(UiCommand::SelectTab(first_tab))
            .expect("restore");
        assert!(!engine.tab_by_id(first_tab).expect("tab").is_suspended);
        assert!(restore_out.browser_commands.iter().any(|cmd| matches!(
            cmd,
            BrowserCommand::CreateTab { tab, .. }
                if tab.id == first_tab && tab.container_id == first_container
        )));
    }

    #[test]
    fn creates_persistent_and_ephemeral_spaces_with_isolated_containers() {
        let (mut engine, _) = CoreEngine::with_default_space();
        let personal_space = engine.active_space_id();

        let work_out = engine
            .dispatch(UiCommand::CreateSpace {
                name: String::from("Work"),
                color: String::from("#10B981"),
                is_ephemeral: false,
            })
            .expect("create work space");
        assert!(work_out
            .storage_commands
            .iter()
            .any(|c| matches!(c, StorageCommand::SaveSpace(_))));
        assert_eq!(engine.spaces().len(), 2);

        let eph_out = engine
            .dispatch(UiCommand::CreateSpace {
                name: String::from("Incognito"),
                color: String::from("#EF4444"),
                is_ephemeral: true,
            })
            .expect("create ephemeral space");
        assert!(eph_out.storage_commands.is_empty());
        assert!(engine.active_container().expect("active").is_ephemeral);

        engine
            .dispatch(UiCommand::SelectSpace(personal_space))
            .expect("switch back");
        assert_eq!(engine.active_space_id(), personal_space);
        assert_eq!(engine.tabs_in_active_space().len(), 1);
    }

    #[test]
    fn restores_session_snapshot_without_losing_containers_or_tabs() {
        let c = ContainerProfile::persistent("Research", "#8B5CF6");
        let s = Space::new("Research", "book", "#8B5CF6", c.id, 0);
        let t = Tab::new(s.id, c.id, "https://docs.rs");

        let snapshot = SessionSnapshot {
            spaces: vec![s.clone()],
            containers: vec![c.clone()],
            tabs: vec![t.clone()],
            split_layouts: Vec::new(),
            shield_rules: vec![ShieldRule {
                container_id: Some(c.id),
                domain: String::from("docs.rs"),
                allowlisted: true,
            }],
            settings: AppSettings::default(),
        };

        let (engine, out) = CoreEngine::from_session(snapshot);
        assert_eq!(engine.active_space_id(), s.id);
        assert_eq!(engine.active_tab_id(), Some(t.id));
        assert!(engine.is_active_site_shield_paused());
        assert!(out
            .browser_commands
            .iter()
            .any(|cmd| matches!(cmd, BrowserCommand::EnsureContainer(p) if p.id == c.id)));
        assert!(out
            .browser_commands
            .iter()
            .any(|cmd| matches!(cmd, BrowserCommand::CreateTab { tab, .. } if tab.id == t.id)));
    }

    #[test]
    fn shield_blocked_events_and_site_toggle_update_counts_and_rules() {
        let (mut engine, _) = CoreEngine::with_default_space();
        let tab_id = engine.active_tab_id().expect("tab");
        let cid = engine.active_tab().expect("tab").container_id;

        engine
            .dispatch(UiCommand::Navigate {
                tab_id,
                input: String::from("https://example.com"),
            })
            .expect("navigate");

        engine
            .dispatch(UiCommand::BrowserCallback(BrowserEvent::ShieldBlocked {
                tab_id: Some(tab_id),
                container_id: cid,
                url: String::from("https://doubleclick.net/ad.js"),
                rule: Some(String::from("||doubleclick.net^")),
            }))
            .expect("blocked event");

        assert_eq!(engine.global_blocked_count(), 1);
        assert_eq!(engine.active_tab().expect("tab").blocked_count, 1);

        assert!(!engine.is_active_site_shield_paused());
        let toggle_out = engine
            .dispatch(UiCommand::ToggleShieldForActiveSite)
            .expect("toggle shield");
        assert!(engine.is_active_site_shield_paused());
        assert!(toggle_out
            .storage_commands
            .iter()
            .any(|c| matches!(c, StorageCommand::SaveShieldRule(r) if r.allowlisted)));
    }
}
