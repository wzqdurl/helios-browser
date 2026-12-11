use std::collections::HashMap;

use crate::model::{Tab, TabId};

/// Default inactivity threshold before a background tab's CEF renderer is unloaded (15 minutes).
pub const DEFAULT_SUSPEND_TIMEOUT_MS: i64 = 15 * 60 * 1_000;

/// Tracks tab activity timestamps and selects idle background tabs for renderer unloading
/// so Helios minimizes RAM consumption while preserving session state and `ContainerId`.
#[derive(Debug, Clone)]
pub struct TabSuspender {
    inactivity_timeout_ms: i64,
    last_active_ms: HashMap<TabId, i64>,
}

impl Default for TabSuspender {
    fn default() -> Self {
        Self::new(DEFAULT_SUSPEND_TIMEOUT_MS)
    }
}

impl TabSuspender {
    #[must_use]
    pub fn new(inactivity_timeout_ms: i64) -> Self {
        Self {
            inactivity_timeout_ms: inactivity_timeout_ms.max(1_000),
            last_active_ms: HashMap::new(),
        }
    }

    #[must_use]
    pub const fn inactivity_timeout_ms(&self) -> i64 {
        self.inactivity_timeout_ms
    }

    pub fn set_inactivity_timeout_ms(&mut self, timeout_ms: i64) {
        // `0` disables automatic tab suspension ("Nunca").
        self.inactivity_timeout_ms = if timeout_ms <= 0 {
            0
        } else {
            timeout_ms.max(1_000)
        };
    }

    /// Marks `tab_id` as recently active at `now_unix_ms`.
    pub fn touch(&mut self, tab_id: TabId, now_unix_ms: i64) {
        self.last_active_ms.insert(tab_id, now_unix_ms);
    }

    /// Removes tracking state when a tab is closed.
    pub fn remove(&mut self, tab_id: TabId) {
        self.last_active_ms.remove(&tab_id);
    }

    /// Returns all tab IDs eligible for suspension at `now_unix_ms`.
    /// Never suspends currently visible tabs (including all panes in Split View),
    /// pinned tabs, audible tabs, or tabs already suspended.
    #[must_use]
    pub fn collect_candidates(
        &self,
        tabs: &[Tab],
        visible_tab_ids: &[TabId],
        now_unix_ms: i64,
    ) -> Vec<TabId> {
        if self.inactivity_timeout_ms == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for tab in tabs {
            if !tab.can_suspend() || visible_tab_ids.contains(&tab.id) {
                continue;
            }
            if let Some(&last_ms) = self.last_active_ms.get(&tab.id) {
                if now_unix_ms.saturating_sub(last_ms) >= self.inactivity_timeout_ms {
                    out.push(tab.id);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ContainerId, SpaceId};

    #[test]
    fn suspender_selects_idle_tabs_and_protects_visible_pinned_and_audible() {
        let mut suspender = TabSuspender::new(60_000);
        let space = SpaceId::new();
        let container = ContainerId::new();

        let idle_tab = Tab::new(space, container, "https://idle.example.com");
        let visible_tab = Tab::new(space, container, "https://visible.example.com");
        let mut pinned_tab = Tab::new(space, container, "https://pinned.example.com");
        pinned_tab.is_pinned = true;
        let mut audible_tab = Tab::new(space, container, "https://music.example.com");
        audible_tab.is_audible = true;

        let t0 = 1_000_000;
        for tab in [&idle_tab, &visible_tab, &pinned_tab, &audible_tab] {
            suspender.touch(tab.id, t0);
        }

        let tabs = vec![
            idle_tab.clone(),
            visible_tab.clone(),
            pinned_tab,
            audible_tab,
        ];

        // Before timeout -> none
        assert!(suspender
            .collect_candidates(&tabs, &[visible_tab.id], t0 + 30_000)
            .is_empty());

        // After timeout -> only idle_tab
        let candidates = suspender.collect_candidates(&tabs, &[visible_tab.id], t0 + 65_000);
        assert_eq!(candidates, vec![idle_tab.id]);
    }
}
