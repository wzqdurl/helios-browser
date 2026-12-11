//! Local browser profile detector and one-click importer for Google Chrome, Microsoft Edge,
//! and Brave on Windows and macOS.
//!
//! Copies Chromium SQLite databases (`History`, `Login Data`) to a temporary scratch path before
//! reading so importing works seamlessly even while Chrome/Edge is currently open.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use helios_core::{
    BookmarkItem, ContainerId, CoreError, DetectedBrowser, HistoryEntry, ImportSelection,
    ImportSummary, ImportedAccount, StoragePort,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use uuid::Uuid;

use crate::SqliteStorage;

/// Detects locally installed Chromium-family browsers (Chrome, Edge, Brave) on Windows & macOS.
#[must_use]
pub fn detect_installed_browsers() -> Vec<DetectedBrowser> {
    let mut found = Vec::new();
    for (id, display_name, path) in candidate_browser_paths() {
        if path.is_dir()
            && (path.join("Bookmarks").is_file()
                || path.join("History").is_file()
                || path.join("Login Data").is_file())
        {
            found.push(DetectedBrowser {
                id: id.to_string(),
                display_name: display_name.to_string(),
                profile_dir: path.to_string_lossy().to_string(),
            });
        }
    }
    found
}

fn candidate_browser_paths() -> Vec<(&'static str, &'static str, PathBuf)> {
    let mut out = Vec::new();

    #[cfg(target_os = "windows")]
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let base = PathBuf::from(local_app_data);
        out.push((
            "chrome",
            "Google Chrome",
            base.join("Google")
                .join("Chrome")
                .join("User Data")
                .join("Default"),
        ));
        out.push((
            "edge",
            "Microsoft Edge",
            base.join("Microsoft")
                .join("Edge")
                .join("User Data")
                .join("Default"),
        ));
        out.push((
            "brave",
            "Brave",
            base.join("BraveSoftware")
                .join("Brave-Browser")
                .join("User Data")
                .join("Default"),
        ));
    }

    #[cfg(target_os = "macos")]
    if let Ok(home) = std::env::var("HOME") {
        let app_support = PathBuf::from(home)
            .join("Library")
            .join("Application Support");
        out.push((
            "chrome",
            "Google Chrome",
            app_support
                .join("Google")
                .join("Chrome")
                .join("Default"),
        ));
        out.push((
            "edge",
            "Microsoft Edge",
            app_support.join("Microsoft Edge").join("Default"),
        ));
        out.push((
            "brave",
            "Brave",
            app_support
                .join("BraveSoftware")
                .join("Brave-Browser")
                .join("Default"),
        ));
    }

    out
}

/// Imports selected categories (Bookmarks, History/Frequent Sites, Saved Accounts metadata)
/// from `browser` into `storage` scoped to `profile_id`.
pub fn import_from_browser(
    storage: &SqliteStorage,
    profile_id: ContainerId,
    browser: &DetectedBrowser,
    selection: ImportSelection,
) -> Result<ImportSummary, CoreError> {
    let profile_path = Path::new(&browser.profile_dir);
    let mut bookmarks_imported = 0usize;
    let mut history_imported = 0usize;
    let mut accounts_imported = 0usize;

    if selection.bookmarks {
        let bm_path = profile_path.join("Bookmarks");
        if bm_path.is_file() {
            let items = parse_chromium_bookmarks(&bm_path, profile_id)?;
            bookmarks_imported = items.len();
            for item in items {
                storage.save_bookmark(&item)?;
            }
        }
    }

    if selection.history {
        let hist_path = profile_path.join("History");
        if hist_path.is_file() {
            let entries = read_chromium_history(&hist_path, profile_id, 100)?;
            history_imported = entries.len();
            for (entry, domain, visits) in entries {
                storage.record_history(&entry)?;
                if !domain.is_empty() {
                    let title = if entry.title.is_empty() {
                        domain.clone()
                    } else {
                        entry.title.clone()
                    };
                    for _ in 0..visits.clamp(1, 5) {
                        storage.upsert_site_visit(
                            &domain,
                            &entry.url,
                            &title,
                            entry.visited_at_unix_ms,
                        )?;
                    }
                }
            }
        }
    }

    if selection.accounts {
        let logins_path = profile_path.join("Login Data");
        if logins_path.is_file() {
            let accounts =
                read_chromium_accounts(&logins_path, profile_id, &browser.display_name)?;
            accounts_imported = accounts.len();
            for acc in accounts {
                storage.save_imported_account(&acc)?;
            }
        }
    }

    storage.flush()?;

    Ok(ImportSummary {
        browser_name: browser.display_name.clone(),
        bookmarks_imported,
        history_imported,
        accounts_imported,
    })
}

fn parse_chromium_bookmarks(
    path: &Path,
    profile_id: ContainerId,
) -> Result<Vec<BookmarkItem>, CoreError> {
    let raw = std::fs::read_to_string(path)
        .map_err(|err| CoreError::Storage(format!("failed to read Bookmarks: {err}")))?;
    let json: Value = serde_json::from_str(&raw)
        .map_err(|err| CoreError::Storage(format!("invalid Bookmarks JSON: {err}")))?;

    let mut out = Vec::new();
    let now = now_unix_ms();
    if let Some(roots) = json.get("roots").and_then(Value::as_object) {
        for (root_name, node) in roots {
            collect_bookmark_nodes(node, root_name, profile_id, now, &mut out);
        }
    }
    Ok(out)
}

fn collect_bookmark_nodes(
    node: &Value,
    folder: &str,
    profile_id: ContainerId,
    now_ms: i64,
    out: &mut Vec<BookmarkItem>,
) {
    let kind = node.get("type").and_then(Value::as_str).unwrap_or("");
    if kind == "url" {
        let title = node
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let url = node
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !url.is_empty() && (url.starts_with("https://") || url.starts_with("http://")) {
            out.push(BookmarkItem {
                id: Uuid::new_v4().to_string(),
                profile_id,
                title: if title.is_empty() {
                    url.to_string()
                } else {
                    title.to_string()
                },
                url: url.to_string(),
                folder: folder.to_string(),
                created_at_unix_ms: now_ms,
            });
        }
        return;
    }

    let next_folder = node
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(folder);
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for child in children {
            collect_bookmark_nodes(child, next_folder, profile_id, now_ms, out);
        }
    }
}

fn copy_to_temp_sqlite(src: &Path, tag: &str) -> Result<PathBuf, CoreError> {
    let tmp = std::env::temp_dir().join(format!("helios-import-{tag}-{}.db", Uuid::new_v4()));
    std::fs::copy(src, &tmp)
        .map_err(|err| CoreError::Storage(format!("failed to stage {tag} db: {err}")))?;
    Ok(tmp)
}

fn read_chromium_history(
    src: &Path,
    profile_id: ContainerId,
    limit: usize,
) -> Result<Vec<(HistoryEntry, String, u64)>, CoreError> {
    let tmp = copy_to_temp_sqlite(src, "history")?;
    let result = (|| -> Result<Vec<(HistoryEntry, String, u64)>, CoreError> {
        let conn = Connection::open_with_flags(&tmp, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|err| CoreError::Storage(format!("open Chromium History failed: {err}")))?;
        let mut stmt = conn
            .prepare(
                "SELECT url, title, visit_count FROM urls
                 WHERE url LIKE 'http%'
                 ORDER BY visit_count DESC, last_visit_time DESC
                 LIMIT ?1",
            )
            .map_err(|err| CoreError::Storage(format!("prepare Chromium History failed: {err}")))?;

        let now = now_unix_ms();
        let rows = stmt
            .query_map([i64::try_from(limit).unwrap_or(100)], |row| {
                let url: String = row.get(0)?;
                let title: String = row.get(1).unwrap_or_default();
                let visits_i64: i64 = row.get(2).unwrap_or(1);
                Ok((url, title, u64::try_from(visits_i64.max(1)).unwrap_or(1)))
            })
            .map_err(|err| CoreError::Storage(format!("query Chromium History failed: {err}")))?;

        let mut out = Vec::new();
        for (url, title, visits) in rows.flatten() {
            let domain = extract_host(&url).unwrap_or_default();
            out.push((
                HistoryEntry {
                    url,
                    title,
                    container_id: profile_id,
                    visited_at_unix_ms: now,
                },
                domain,
                visits,
            ));
        }
        Ok(out)
    })();

    let _ = std::fs::remove_file(&tmp);
    result
}

fn read_chromium_accounts(
    src: &Path,
    profile_id: ContainerId,
    browser_name: &str,
) -> Result<Vec<ImportedAccount>, CoreError> {
    let tmp = copy_to_temp_sqlite(src, "logins")?;
    let result = (|| -> Result<Vec<ImportedAccount>, CoreError> {
        let conn = Connection::open_with_flags(&tmp, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|err| CoreError::Storage(format!("open Chromium Login Data failed: {err}")))?;
        let mut stmt = conn
            .prepare(
                "SELECT origin_url, username_value FROM logins
                 WHERE username_value != '' AND origin_url LIKE 'http%'
                 LIMIT 200",
            )
            .map_err(|err| {
                CoreError::Storage(format!("prepare Chromium Login Data failed: {err}"))
            })?;

        let rows = stmt
            .query_map([], |row| {
                Ok(ImportedAccount {
                    profile_id,
                    origin_url: row.get(0)?,
                    username: row.get(1)?,
                    browser_source: browser_name.to_string(),
                })
            })
            .map_err(|err| {
                CoreError::Storage(format!("query Chromium Login Data failed: {err}"))
            })?;

        Ok(rows.flatten().collect())
    })();

    let _ = std::fs::remove_file(&tmp);
    result
}

fn extract_host(url: &str) -> Option<String> {
    let stripped = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = stripped.split('/').next()?.split(':').next()?;
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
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

    #[test]
    fn imports_bookmarks_history_and_accounts_from_chromium_profile() {
        let dir = std::env::temp_dir().join(format!("helios-mock-chrome-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create mock dir");

        // 1. Mock Bookmarks JSON
        let bookmarks_json = r#"{
            "roots": {
                "bookmark_bar": {
                    "type": "folder",
                    "name": "Bookmarks bar",
                    "children": [
                        { "type": "url", "name": "GitHub", "url": "https://github.com" },
                        { "type": "url", "name": "Rust", "url": "https://www.rust-lang.org" }
                    ]
                }
            }
        }"#;
        std::fs::write(dir.join("Bookmarks"), bookmarks_json).expect("write Bookmarks");

        // 2. Mock History SQLite DB
        let hist_conn = Connection::open(dir.join("History")).expect("open mock History");
        hist_conn
            .execute_batch(
                "CREATE TABLE urls (id INTEGER PRIMARY KEY, url TEXT, title TEXT, visit_count INTEGER, last_visit_time INTEGER);
                 INSERT INTO urls VALUES (1, 'https://docs.rs', 'Docs.rs', 12, 13300000000000000);
                 INSERT INTO urls VALUES (2, 'https://crates.io', 'Crates.io', 4, 13300000000000000);",
            )
            .expect("seed mock History");
        drop(hist_conn);

        // 3. Mock Login Data SQLite DB
        let login_conn = Connection::open(dir.join("Login Data")).expect("open mock Login Data");
        login_conn
            .execute_batch(
                "CREATE TABLE logins (origin_url TEXT, username_value TEXT);
                 INSERT INTO logins VALUES ('https://github.com/login', 'wzqdurl@helios.dev');",
            )
            .expect("seed mock Login Data");
        drop(login_conn);

        let helios_db = dir.join("helios-test.db");
        let storage = SqliteStorage::open(helios_db).expect("open helios db");
        let profile_id = ContainerId::new();
        let browser = DetectedBrowser {
            id: String::from("chrome"),
            display_name: String::from("Google Chrome"),
            profile_dir: dir.to_string_lossy().to_string(),
        };

        let summary = import_from_browser(
            &storage,
            profile_id,
            &browser,
            ImportSelection::default(),
        )
        .expect("import succeeds");

        assert_eq!(summary.bookmarks_imported, 2);
        assert_eq!(summary.history_imported, 2);
        assert_eq!(summary.accounts_imported, 1);

        let top_sites = storage.load_top_sites(6).expect("top sites");
        assert!(top_sites.iter().any(|s| s.domain == "docs.rs"));

        drop(storage);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
