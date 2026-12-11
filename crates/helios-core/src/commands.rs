use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::model::{Space, SpaceId, SplitDirection, Tab, TabId};
use crate::ports::HistoryHit;

/// Action executed when a user selects an entry in the Command Palette (`Cmd+K` / `Ctrl+K`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandAction {
    NewTab,
    CloseActiveTab,
    SwitchTab(TabId),
    SelectSpace(SpaceId),
    CreateSpace { is_ephemeral: bool },
    SplitView(SplitDirection),
    CloseSplitPane,
    ToggleShield,
    ToggleSidebar,
    OpenIncognito,
    OpenHistory,
    OpenDownloads,
    ToggleReaderMode,
    ToggleFindInPage,
    CaptureScreenshot,
    TogglePiP,
    OpenUrl(String),
}

/// Single searchable item rendered in the Command Palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandItem {
    pub title: String,
    pub subtitle: String,
    pub shortcut: Option<&'static str>,
    pub action: CommandAction,
}

/// Unified fuzzy command registry powered by `nucleo-matcher`.
/// Combines built-in browser commands, open tabs, Spaces, and SQLite FTS5 history results.
#[derive(Default)]
pub struct CommandRegistry;

impl CommandRegistry {
    #[must_use]
    pub fn build_items(
        tabs: &[Tab],
        spaces: &[Space],
        history_hits: &[HistoryHit],
    ) -> Vec<CommandItem> {
        let mut items = vec![
            CommandItem {
                title: String::from("Modo Incógnito"),
                subtitle: String::from("Abrir sesión privada en RAM con Shield estricto"),
                shortcut: Some("Ctrl/Cmd+Shift+N"),
                action: CommandAction::OpenIncognito,
            },
            CommandItem {
                title: String::from("Historial"),
                subtitle: String::from("Ver, buscar o borrar el historial de navegación"),
                shortcut: Some("Ctrl/Cmd+H"),
                action: CommandAction::OpenHistory,
            },
            CommandItem {
                title: String::from("Descargas"),
                subtitle: String::from("Ver archivos descargados y abrir carpeta"),
                shortcut: Some("Ctrl/Cmd+J"),
                action: CommandAction::OpenDownloads,
            },
            CommandItem {
                title: String::from("Modo Lector Editorial"),
                subtitle: String::from("Vista limpia 68ch sin distracciones con tema Claro/Sepia/Noche"),
                shortcut: Some("Alt+R"),
                action: CommandAction::ToggleReaderMode,
            },
            CommandItem {
                title: String::from("Buscar en la página"),
                subtitle: String::from("Resaltar coincidencias dentro del documento activo"),
                shortcut: Some("Ctrl/Cmd+F"),
                action: CommandAction::ToggleFindInPage,
            },
            CommandItem {
                title: String::from("Captura rápida de pantalla"),
                subtitle: String::from("Guardar PNG directo desde el buffer OSR sin copias extra"),
                shortcut: Some("Ctrl/Cmd+Shift+S"),
                action: CommandAction::CaptureScreenshot,
            },
            CommandItem {
                title: String::from("Picture-in-Picture (PiP)"),
                subtitle: String::from("Ventana flotante para video o canal en vivo activo"),
                shortcut: None,
                action: CommandAction::TogglePiP,
            },
            CommandItem {
                title: String::from("New Tab"),
                subtitle: String::from("Open a new tab in the active Space"),
                shortcut: Some("Ctrl/Cmd+T"),
                action: CommandAction::NewTab,
            },
            CommandItem {
                title: String::from("Close Active Tab"),
                subtitle: String::from("Close the currently focused tab"),
                shortcut: Some("Ctrl/Cmd+W"),
                action: CommandAction::CloseActiveTab,
            },
            CommandItem {
                title: String::from("Split View Vertically"),
                subtitle: String::from("Place two tabs side-by-side in Split View"),
                shortcut: Some("Ctrl/Cmd+Shift+D"),
                action: CommandAction::SplitView(SplitDirection::Vertical),
            },
            CommandItem {
                title: String::from("Split View Horizontally"),
                subtitle: String::from("Stack two tabs top-and-bottom in Split View"),
                shortcut: None,
                action: CommandAction::SplitView(SplitDirection::Horizontal),
            },
            CommandItem {
                title: String::from("Close Split Pane"),
                subtitle: String::from("Collapse the active Split View pane"),
                shortcut: None,
                action: CommandAction::CloseSplitPane,
            },
            CommandItem {
                title: String::from("Toggle Helios Shield for Site"),
                subtitle: String::from("Pause or resume ad & tracker blocking on this domain"),
                shortcut: None,
                action: CommandAction::ToggleShield,
            },
            CommandItem {
                title: String::from("Toggle Sidebar"),
                subtitle: String::from("Collapse or expand the vertical sidebar"),
                shortcut: None,
                action: CommandAction::ToggleSidebar,
            },
            CommandItem {
                title: String::from("New Persistent Space"),
                subtitle: String::from("Create a new Space with its own isolated Container"),
                shortcut: None,
                action: CommandAction::CreateSpace {
                    is_ephemeral: false,
                },
            },
            CommandItem {
                title: String::from("New Ephemeral RAM Space"),
                subtitle: String::from("Create a RAM-only Container (zero disk footprint)"),
                shortcut: None,
                action: CommandAction::CreateSpace { is_ephemeral: true },
            },
        ];

        for space in spaces {
            items.push(CommandItem {
                title: format!("Switch Space: {}", space.name),
                subtitle: String::from("Space / Isolated Container"),
                shortcut: None,
                action: CommandAction::SelectSpace(space.id),
            });
        }

        for tab in tabs {
            let title = if tab.navigation.title.is_empty() {
                tab.navigation.url.clone()
            } else {
                tab.navigation.title.clone()
            };
            let suffix = if tab.is_suspended { " [Suspended]" } else { "" };
            items.push(CommandItem {
                title: format!("Tab: {title}{suffix}"),
                subtitle: tab.navigation.url.clone(),
                shortcut: None,
                action: CommandAction::SwitchTab(tab.id),
            });
        }

        for hit in history_hits {
            items.push(CommandItem {
                title: format!("History: {}", hit.title),
                subtitle: hit.url.clone(),
                shortcut: None,
                action: CommandAction::OpenUrl(hit.url.clone()),
            });
        }

        items
    }

    /// Performs fuzzy matching over `items` using `nucleo-matcher`, returning the top `limit` results.
    #[must_use]
    pub fn search(
        query: &str,
        tabs: &[Tab],
        spaces: &[Space],
        history_hits: &[HistoryHit],
        limit: usize,
    ) -> Vec<CommandItem> {
        let items = Self::build_items(tabs, spaces, history_hits);
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return items.into_iter().take(limit).collect();
        }

        let mut matcher = Matcher::new(Config::DEFAULT);
        let pattern = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
        let mut buf = Vec::new();

        let mut scored: Vec<(u32, CommandItem)> = items
            .into_iter()
            .filter_map(|item| {
                let haystack = format!("{} {}", item.title, item.subtitle);
                let utf32 = Utf32Str::new(&haystack, &mut buf);
                let score = pattern.score(utf32, &mut matcher)?;
                Some((score, item))
            })
            .collect();

        scored.sort_by_key(|a| std::cmp::Reverse(a.0));
        scored
            .into_iter()
            .take(limit)
            .map(|(_, item)| item)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ContainerId;

    #[test]
    fn fuzzy_search_ranks_commands_tabs_and_history() {
        let cid = ContainerId::new();
        let space = Space::new("Work", "briefcase", "#2563EB", cid, 0);
        let mut tab = Tab::new(space.id, cid, "https://github.com/helios");
        tab.navigation.title = String::from("Helios Repository");

        let history = vec![HistoryHit {
            url: String::from("https://docs.rs/wgpu"),
            title: String::from("wgpu — Rust GPU API"),
            container_id: cid,
            visit_count: 5,
        }];

        let split_results = CommandRegistry::search("splv", &[tab.clone()], &[space.clone()], &history, 5);
        assert!(split_results
            .iter()
            .any(|i| i.action == CommandAction::SplitView(SplitDirection::Vertical)));

        let hist_results = CommandRegistry::search("wgpu", &[tab], &[space], &history, 5);
        assert!(!hist_results.is_empty());
        assert_eq!(
            hist_results[0].action,
            CommandAction::OpenUrl(String::from("https://docs.rs/wgpu"))
        );
    }
}
