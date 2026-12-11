#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod importer;
pub mod vault;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use helios_core::{
    AppSettings, BookmarkItem, ContainerId, ContainerProfile, CoreError, DownloadRecord,
    DownloadStatus, FingerprintProfile, FingerprintTemplate, HistoryEntry, HistoryHit,
    ImportedAccount, NavigationState, ProxyConfig, QuickAccessSite, SavedCredential,
    SessionSnapshot, ShieldMode, ShieldRule, SitePermissions, Space, SpaceId, SplitNode,
    StoragePort, Tab, TabId,
};
use rusqlite::{Connection, OpenFlags, params};
use uuid::Uuid;

pub use importer::{detect_installed_browsers, import_from_browser};
pub use vault::LocalVault;

const SCHEMA_SQL: &str = include_str!("schema.sql");

enum WriteOp {
    SaveContainer(ContainerProfile),
    DeleteContainer(ContainerId),
    SaveSpace(Space),
    DeleteSpace(SpaceId),
    SaveTab(Tab),
    DeleteTab(TabId),
    RecordHistory(HistoryEntry),
    SaveShieldRule(ShieldRule),
    SaveSplitLayout(SpaceId, SplitNode),
    SaveSettings(AppSettings),
    SaveFavicon {
        domain: String,
        mime_type: String,
        bytes: Vec<u8>,
        updated_at_unix_ms: i64,
    },
    UpsertSiteVisit {
        domain: String,
        url: String,
        title: String,
        visited_at_unix_ms: i64,
    },
    SetSitePinned {
        domain: String,
        url: String,
        title: String,
        pinned: bool,
        now_unix_ms: i64,
    },
    RemoveQuickSite(String),
    SaveBookmark(BookmarkItem),
    SaveImportedAccount(ImportedAccount),
    ClearHistory,
    RecordDownload(DownloadRecord),
    SaveSiteZoom {
        domain: String,
        zoom_percent: u32,
    },
    SaveVaultSecret {
        profile_id: ContainerId,
        secret_key: String,
        ciphertext: Vec<u8>,
        updated_at_unix_ms: i64,
    },
    DeleteVaultSecret {
        profile_id: ContainerId,
        secret_key: String,
    },
    SaveSitePermissions(SitePermissions),
    Flush(Sender<Result<(), String>>),
    Shutdown,
}

/// Low-RAM SQLite persistence backend (WAL + FTS5) with a dedicated single-writer background thread
/// and a separate read-only WAL connection so UI and CEF threads never block on disk writes.
pub struct SqliteStorage {
    db_path: PathBuf,
    writer_tx: Sender<WriteOp>,
    writer_handle: Mutex<Option<JoinHandle<()>>>,
    reader_conn: Mutex<Connection>,
    vault: LocalVault,
}

impl SqliteStorage {
    /// Opens or creates the SQLite database at `db_path`, applies WAL + low-RAM PRAGMAs,
    /// runs schema migrations, and starts the dedicated background writer thread.
    pub fn open(db_path: PathBuf) -> Result<Self, CoreError> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| CoreError::Storage(format!("failed to create db dir: {err}")))?;
        }

        let writer_conn = Connection::open(&db_path)
            .map_err(|err| CoreError::Storage(format!("failed to open sqlite writer: {err}")))?;
        configure_writer_pragmas(&writer_conn)?;
        writer_conn
            .execute_batch(SCHEMA_SQL)
            .map_err(|err| CoreError::Storage(format!("failed to apply schema: {err}")))?;

        let reader_conn = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|err| CoreError::Storage(format!("failed to open sqlite reader: {err}")))?;
        configure_reader_pragmas(&reader_conn)?;

        let (writer_tx, writer_rx) = mpsc::channel::<WriteOp>();
        let handle = thread::Builder::new()
            .name(String::from("helios-sqlite-writer"))
            .spawn(move || {
                writer_loop(writer_conn, writer_rx);
            })
            .map_err(|err| CoreError::Storage(format!("failed to spawn sqlite writer: {err}")))?;

        let vault_key_path = db_path
            .parent()
            .map(|p| p.join(".helios-vault.key"))
            .unwrap_or_else(|| PathBuf::from(".helios-vault.key"));
        let vault = LocalVault::open_or_create(&vault_key_path)?;

        Ok(Self {
            db_path,
            writer_tx,
            writer_handle: Mutex::new(Some(handle)),
            reader_conn: Mutex::new(reader_conn),
            vault,
        })
    }

    #[must_use]
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// Blocks until all previously queued write operations have been committed by the writer thread.
    pub fn flush(&self) -> Result<(), CoreError> {
        let (ack_tx, ack_rx) = mpsc::channel();
        self.writer_tx
            .send(WriteOp::Flush(ack_tx))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))?;
        match ack_rx.recv() {
            Ok(Ok(())) => Ok(()),
            Ok(Err(msg)) => Err(CoreError::Storage(msg)),
            Err(err) => Err(CoreError::Storage(format!("flush ack failed: {err}"))),
        }
    }

    /// Queues deletion of a space (and its tabs via `ON DELETE CASCADE`).
    pub fn delete_space(&self, space_id: SpaceId) -> Result<(), CoreError> {
        self.writer_tx
            .send(WriteOp::DeleteSpace(space_id))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    /// Persists a real website favicon (`.png` / `.ico`) keyed by normalized domain.
    pub fn save_favicon(
        &self,
        domain: &str,
        mime_type: &str,
        bytes: Vec<u8>,
    ) -> Result<(), CoreError> {
        let normalized = domain.trim().to_ascii_lowercase();
        if normalized.is_empty() || bytes.is_empty() {
            return Ok(());
        }
        let updated_at_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        self.writer_tx
            .send(WriteOp::SaveFavicon {
                domain: normalized,
                mime_type: mime_type.to_string(),
                bytes,
                updated_at_unix_ms,
            })
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    /// Loads all cached website favicons from SQLite (`domain -> raw image bytes`).
    pub fn load_all_favicons(&self) -> Result<HashMap<String, Vec<u8>>, CoreError> {
        let conn = self
            .reader_conn
            .lock()
            .map_err(|_| CoreError::Storage(String::from("reader lock poisoned")))?;
        let mut stmt = conn
            .prepare("SELECT domain, bytes FROM favicons")
            .map_err(|err| CoreError::Storage(format!("prepare favicons failed: {err}")))?;
        let rows = stmt
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)))
            .map_err(|err| CoreError::Storage(format!("query favicons failed: {err}")))?;

        let mut map = HashMap::new();
        for (domain, bytes) in rows.flatten() {
            map.insert(domain, bytes);
        }
        Ok(map)
    }

    /// Increments the visit counter for `domain` in `site_visits` for dynamic Quick Access rotation.
    pub fn upsert_site_visit(
        &self,
        domain: &str,
        url: &str,
        title: &str,
        visited_at_unix_ms: i64,
    ) -> Result<(), CoreError> {
        let normalized = domain.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Ok(());
        }
        self.writer_tx
            .send(WriteOp::UpsertSiteVisit {
                domain: normalized,
                url: url.to_string(),
                title: title.to_string(),
                visited_at_unix_ms,
            })
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    /// Pins or unpins a site in `site_visits` so pinned shortcuts stay fixed on `Inicio`.
    pub fn set_site_pinned(
        &self,
        domain: &str,
        url: &str,
        title: &str,
        pinned: bool,
    ) -> Result<(), CoreError> {
        let normalized = domain.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Ok(());
        }
        let now_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        self.writer_tx
            .send(WriteOp::SetSitePinned {
                domain: normalized,
                url: url.to_string(),
                title: title.to_string(),
                pinned,
                now_unix_ms,
            })
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    /// Removes a domain from `site_visits`.
    pub fn remove_quick_site(&self, domain: &str) -> Result<(), CoreError> {
        let normalized = domain.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Ok(());
        }
        self.writer_tx
            .send(WriteOp::RemoveQuickSite(normalized))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    /// Loads top Quick Access sites ranked by `(pinned DESC, visit_count DESC, last_visited DESC)`.
    pub fn load_top_sites(&self, limit: usize) -> Result<Vec<QuickAccessSite>, CoreError> {
        let conn = self
            .reader_conn
            .lock()
            .map_err(|_| CoreError::Storage(String::from("reader lock poisoned")))?;
        let mut stmt = conn
            .prepare(
                "SELECT domain, url, title, visit_count, last_visited, pinned
                 FROM site_visits
                 ORDER BY pinned DESC, visit_count DESC, last_visited DESC
                 LIMIT ?1",
            )
            .map_err(|err| CoreError::Storage(format!("prepare site_visits failed: {err}")))?;
        let rows = stmt
            .query_map(params![i64::try_from(limit).unwrap_or(6)], |row| {
                let count_i64: i64 = row.get(3)?;
                let pinned_i32: i32 = row.get(5)?;
                Ok(QuickAccessSite {
                    domain: row.get(0)?,
                    url: row.get(1)?,
                    title: row.get(2)?,
                    visit_count: u64::try_from(count_i64.max(0)).unwrap_or(0),
                    last_visited_unix_ms: row.get(4)?,
                    pinned: pinned_i32 != 0,
                })
            })
            .map_err(|err| CoreError::Storage(format!("query site_visits failed: {err}")))?;

        Ok(rows.flatten().collect())
    }

    pub fn save_bookmark(&self, bookmark: &BookmarkItem) -> Result<(), CoreError> {
        self.writer_tx
            .send(WriteOp::SaveBookmark(bookmark.clone()))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    pub fn save_imported_account(&self, account: &ImportedAccount) -> Result<(), CoreError> {
        self.writer_tx
            .send(WriteOp::SaveImportedAccount(account.clone()))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    pub fn clear_history(&self) -> Result<(), CoreError> {
        self.writer_tx
            .send(WriteOp::ClearHistory)
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    pub fn record_download(&self, download: &DownloadRecord) -> Result<(), CoreError> {
        self.writer_tx
            .send(WriteOp::RecordDownload(download.clone()))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    /// Lists the most recent browsing history entries (for the internal Historial view).
    pub fn list_recent_history(&self, limit: usize) -> Result<Vec<HistoryHit>, CoreError> {
        let conn = self
            .reader_conn
            .lock()
            .map_err(|_| CoreError::Storage(String::from("reader lock poisoned")))?;
        let mut stmt = conn
            .prepare(
                "SELECT url, title, container_id, visit_count
                 FROM history_visits
                 ORDER BY visited_at_unix_ms DESC
                 LIMIT ?1",
            )
            .map_err(|err| CoreError::Storage(format!("prepare recent history failed: {err}")))?;
        let rows = stmt
            .query_map(params![i64::try_from(limit).unwrap_or(50)], |row| {
                let url: String = row.get(0)?;
                let title: String = row.get(1)?;
                let cid_raw: String = row.get(2)?;
                let visits_i64: i64 = row.get(3)?;
                let cid = Uuid::parse_str(&cid_raw)
                    .map(ContainerId::from_uuid)
                    .unwrap_or_else(|_| ContainerId::new());
                Ok(HistoryHit {
                    url,
                    title,
                    container_id: cid,
                    visit_count: u64::try_from(visits_i64.max(1)).unwrap_or(1),
                })
            })
            .map_err(|err| CoreError::Storage(format!("query recent history failed: {err}")))?;

        Ok(rows.flatten().collect())
    }

    /// Lists persisted download records ordered by most recent first.
    pub fn list_downloads(&self, limit: usize) -> Result<Vec<DownloadRecord>, CoreError> {
        let conn = self
            .reader_conn
            .lock()
            .map_err(|_| CoreError::Storage(String::from("reader lock poisoned")))?;
        let mut stmt = conn
            .prepare(
                "SELECT id, filename, url, target_path, size_bytes, status, started_at_unix_ms
                 FROM downloads
                 ORDER BY started_at_unix_ms DESC
                 LIMIT ?1",
            )
            .map_err(|err| CoreError::Storage(format!("prepare downloads failed: {err}")))?;
        let rows = stmt
            .query_map(params![i64::try_from(limit).unwrap_or(50)], |row| {
                let size_i64: i64 = row.get(4)?;
                let status_str: String = row.get(5)?;
                let status = match status_str.as_str() {
                    "in_progress" => DownloadStatus::InProgress,
                    "cancelled" => DownloadStatus::Cancelled,
                    "failed" => DownloadStatus::Failed,
                    _ => DownloadStatus::Completed,
                };
                Ok(DownloadRecord {
                    id: row.get(0)?,
                    filename: row.get(1)?,
                    url: row.get(2)?,
                    target_path: row.get(3)?,
                    size_bytes: u64::try_from(size_i64.max(0)).unwrap_or(0),
                    status,
                    started_at_unix_ms: row.get(6)?,
                })
            })
            .map_err(|err| CoreError::Storage(format!("query downloads failed: {err}")))?;

        Ok(rows.flatten().collect())
    }

    /// Persists per-domain zoom preference (`50`..=`250` percent).
    pub fn save_site_zoom(&self, domain: &str, zoom_percent: u32) -> Result<(), CoreError> {
        let normalized = domain.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Ok(());
        }
        self.writer_tx
            .send(WriteOp::SaveSiteZoom {
                domain: normalized,
                zoom_percent: zoom_percent.clamp(50, 250),
            })
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    /// Loads all persisted per-domain zoom preferences.
    pub fn load_site_zooms(&self) -> Result<HashMap<String, u32>, CoreError> {
        let conn = self
            .reader_conn
            .lock()
            .map_err(|_| CoreError::Storage(String::from("reader lock poisoned")))?;
        let mut stmt = conn
            .prepare("SELECT domain, zoom_percent FROM site_zoom")
            .map_err(|err| CoreError::Storage(format!("prepare site_zoom failed: {err}")))?;
        let rows = stmt
            .query_map([], |row| {
                let domain: String = row.get(0)?;
                let zoom: i64 = row.get(1)?;
                Ok((domain, u32::try_from(zoom.clamp(50, 250)).unwrap_or(100)))
            })
            .map_err(|err| CoreError::Storage(format!("query site_zoom failed: {err}")))?;
        Ok(rows.flatten().collect())
    }

    /// Encrypts a credential with `LocalVault` (ChaCha20-Poly1305) and persists it locally.
    pub fn save_credential(&self, cred: &SavedCredential) -> Result<(), CoreError> {
        let json = serde_json::to_vec(cred)
            .map_err(|err| CoreError::Storage(format!("serialize credential failed: {err}")))?;
        let ciphertext = self.vault.seal(&json)?;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        self.writer_tx
            .send(WriteOp::SaveVaultSecret {
                profile_id: cred.profile_id,
                secret_key: format!("cred:{}", cred.id),
                ciphertext,
                updated_at_unix_ms: now_ms,
            })
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    /// Decrypts and lists all saved credentials for `profile_id` from `LocalVault`.
    pub fn list_credentials(&self, profile_id: ContainerId) -> Result<Vec<SavedCredential>, CoreError> {
        let conn = self
            .reader_conn
            .lock()
            .map_err(|_| CoreError::Storage(String::from("reader lock poisoned")))?;
        let mut stmt = conn
            .prepare(
                "SELECT ciphertext FROM vault_secrets
                 WHERE profile_id = ?1 AND secret_key LIKE 'cred:%'
                 ORDER BY updated_at_unix_ms DESC",
            )
            .map_err(|err| CoreError::Storage(format!("prepare vault_secrets failed: {err}")))?;
        let rows = stmt
            .query_map(params![profile_id.as_uuid_string()], |row| {
                row.get::<_, Vec<u8>>(0)
            })
            .map_err(|err| CoreError::Storage(format!("query vault_secrets failed: {err}")))?;

        let mut out = Vec::new();
        for blob in rows.flatten() {
            if let Ok(plain) = self.vault.open(&blob) {
                if let Ok(cred) = serde_json::from_slice::<SavedCredential>(&plain) {
                    out.push(cred);
                }
            }
        }
        Ok(out)
    }

    /// Removes a saved encrypted credential from `LocalVault`.
    pub fn delete_credential(&self, profile_id: ContainerId, id: &str) -> Result<(), CoreError> {
        self.writer_tx
            .send(WriteOp::DeleteVaultSecret {
                profile_id,
                secret_key: format!("cred:{id}"),
            })
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    /// Persists per-domain hardware & notification permissions.
    pub fn save_site_permissions(&self, perms: &SitePermissions) -> Result<(), CoreError> {
        self.writer_tx
            .send(WriteOp::SaveSitePermissions(perms.clone()))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    /// Loads per-domain permissions (defaults to all denied).
    pub fn load_site_permissions(&self, domain: &str) -> SitePermissions {
        let normalized = domain.trim().to_ascii_lowercase();
        let fallback = SitePermissions::default_for(&normalized);
        let Ok(conn) = self.reader_conn.lock() else {
            return fallback;
        };
        conn.query_row(
            "SELECT camera, microphone, location, notifications FROM site_permissions WHERE domain = ?1",
            params![normalized],
            |row| {
                Ok(SitePermissions {
                    domain: domain.trim().to_ascii_lowercase(),
                    camera: row.get::<_, i32>(0)? != 0,
                    microphone: row.get::<_, i32>(1)? != 0,
                    location: row.get::<_, i32>(2)? != 0,
                    notifications: row.get::<_, i32>(3)? != 0,
                })
            },
        )
        .unwrap_or(fallback)
    }
}

impl Drop for SqliteStorage {
    fn drop(&mut self) {
        let _ = self.writer_tx.send(WriteOp::Shutdown);
        if let Ok(mut guard) = self.writer_handle.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

fn configure_writer_pragmas(conn: &Connection) -> Result<(), CoreError> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = FILE;
         PRAGMA cache_size = -1024;
         PRAGMA mmap_size = 0;
         PRAGMA busy_timeout = 3000;",
    )
    .map_err(|err| CoreError::Storage(format!("failed to set writer pragmas: {err}")))
}

fn configure_reader_pragmas(conn: &Connection) -> Result<(), CoreError> {
    conn.execute_batch(
        "PRAGMA query_only = ON;
         PRAGMA temp_store = FILE;
         PRAGMA cache_size = -1024;
         PRAGMA mmap_size = 0;
         PRAGMA busy_timeout = 3000;",
    )
    .map_err(|err| CoreError::Storage(format!("failed to set reader pragmas: {err}")))
}

fn writer_loop(conn: Connection, rx: mpsc::Receiver<WriteOp>) {
    while let Ok(op) = rx.recv() {
        let res = match op {
            WriteOp::SaveContainer(c) => exec_save_container(&conn, &c),
            WriteOp::DeleteContainer(id) => conn
                .execute("DELETE FROM containers WHERE id = ?1", params![id.as_uuid_string()])
                .map(|_| ()),
            WriteOp::SaveSpace(s) => exec_save_space(&conn, &s),
            WriteOp::DeleteSpace(id) => conn
                .execute("DELETE FROM spaces WHERE id = ?1", params![id.as_uuid_string()])
                .map(|_| ()),
            WriteOp::SaveTab(t) => exec_save_tab(&conn, &t),
            WriteOp::DeleteTab(id) => conn
                .execute("DELETE FROM tabs_session WHERE id = ?1", params![id.as_uuid_string()])
                .map(|_| ()),
            WriteOp::RecordHistory(h) => exec_record_history(&conn, &h),
            WriteOp::SaveShieldRule(r) => exec_save_shield_rule(&conn, &r),
            WriteOp::SaveSplitLayout(sid, layout) => exec_save_split_layout(&conn, sid, &layout),
            WriteOp::SaveSettings(settings) => exec_save_settings(&conn, &settings),
            WriteOp::SaveFavicon {
                domain,
                mime_type,
                bytes,
                updated_at_unix_ms,
            } => exec_save_favicon(&conn, &domain, &mime_type, &bytes, updated_at_unix_ms),
            WriteOp::UpsertSiteVisit {
                domain,
                url,
                title,
                visited_at_unix_ms,
            } => exec_upsert_site_visit(&conn, &domain, &url, &title, visited_at_unix_ms),
            WriteOp::SetSitePinned {
                domain,
                url,
                title,
                pinned,
                now_unix_ms,
            } => exec_set_site_pinned(&conn, &domain, &url, &title, pinned, now_unix_ms),
            WriteOp::RemoveQuickSite(domain) => conn
                .execute("DELETE FROM site_visits WHERE domain = ?1", params![domain])
                .map(|_| ()),
            WriteOp::SaveBookmark(b) => conn
                .execute(
                    "INSERT INTO bookmarks (id, profile_id, title, url, folder, created_at_unix_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(id) DO UPDATE SET title = excluded.title, url = excluded.url",
                    params![
                        b.id,
                        b.profile_id.as_uuid_string(),
                        b.title,
                        b.url,
                        b.folder,
                        b.created_at_unix_ms,
                    ],
                )
                .map(|_| ()),
            WriteOp::SaveImportedAccount(a) => conn
                .execute(
                    "INSERT OR REPLACE INTO saved_accounts (profile_id, origin_url, username, browser_source)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![
                        a.profile_id.as_uuid_string(),
                        a.origin_url,
                        a.username,
                        a.browser_source,
                    ],
                )
                .map(|_| ()),
            WriteOp::ClearHistory => conn
                .execute("DELETE FROM history_visits", [])
                .map(|_| ()),
            WriteOp::RecordDownload(d) => {
                let status_str = match d.status {
                    DownloadStatus::InProgress => "in_progress",
                    DownloadStatus::Completed => "completed",
                    DownloadStatus::Cancelled => "cancelled",
                    DownloadStatus::Failed => "failed",
                };
                conn.execute(
                    "INSERT INTO downloads (id, filename, url, target_path, size_bytes, status, started_at_unix_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(id) DO UPDATE SET status = excluded.status, size_bytes = excluded.size_bytes",
                    params![
                        d.id,
                        d.filename,
                        d.url,
                        d.target_path,
                        i64::try_from(d.size_bytes).unwrap_or(i64::MAX),
                        status_str,
                        d.started_at_unix_ms,
                    ],
                )
                .map(|_| ())
            }
            WriteOp::SaveSiteZoom {
                domain,
                zoom_percent,
            } => conn
                .execute(
                    "INSERT INTO site_zoom (domain, zoom_percent)
                     VALUES (?1, ?2)
                     ON CONFLICT(domain) DO UPDATE SET zoom_percent = excluded.zoom_percent",
                    params![domain, i64::from(zoom_percent.clamp(50, 250))],
                )
                .map(|_| ()),
            WriteOp::SaveVaultSecret {
                profile_id,
                secret_key,
                ciphertext,
                updated_at_unix_ms,
            } => conn
                .execute(
                    "INSERT INTO vault_secrets (profile_id, secret_key, ciphertext, updated_at_unix_ms)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(profile_id, secret_key) DO UPDATE SET
                        ciphertext = excluded.ciphertext,
                        updated_at_unix_ms = excluded.updated_at_unix_ms",
                    params![profile_id.as_uuid_string(), secret_key, ciphertext, updated_at_unix_ms],
                )
                .map(|_| ()),
            WriteOp::DeleteVaultSecret {
                profile_id,
                secret_key,
            } => conn
                .execute(
                    "DELETE FROM vault_secrets WHERE profile_id = ?1 AND secret_key = ?2",
                    params![profile_id.as_uuid_string(), secret_key],
                )
                .map(|_| ()),
            WriteOp::SaveSitePermissions(p) => conn
                .execute(
                    "INSERT INTO site_permissions (domain, camera, microphone, location, notifications)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(domain) DO UPDATE SET
                        camera = excluded.camera,
                        microphone = excluded.microphone,
                        location = excluded.location,
                        notifications = excluded.notifications",
                    params![
                        p.domain.trim().to_ascii_lowercase(),
                        i32::from(p.camera),
                        i32::from(p.microphone),
                        i32::from(p.location),
                        i32::from(p.notifications),
                    ],
                )
                .map(|_| ()),
            WriteOp::Flush(ack) => {
                let _ = ack.send(Ok(()));
                Ok(())
            }
            WriteOp::Shutdown => break,
        };

        if let Err(err) = res {
            tracing::error!(error = %err, "SQLite background writer operation failed");
        }
    }
}

fn shield_mode_to_str(mode: ShieldMode) -> &'static str {
    match mode {
        ShieldMode::Disabled => "disabled",
        ShieldMode::Standard => "standard",
        ShieldMode::Strict => "strict",
    }
}

fn str_to_shield_mode(s: &str) -> ShieldMode {
    match s {
        "disabled" => ShieldMode::Disabled,
        "strict" => ShieldMode::Strict,
        _ => ShieldMode::Standard,
    }
}

fn exec_save_container(conn: &Connection, c: &ContainerProfile) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO containers (id, name, color, storage_dir, is_ephemeral, shield_mode, user_agent_override)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            color = excluded.color,
            storage_dir = excluded.storage_dir,
            is_ephemeral = excluded.is_ephemeral,
            shield_mode = excluded.shield_mode,
            user_agent_override = excluded.user_agent_override",
        params![
            c.id.as_uuid_string(),
            c.name,
            c.color,
            c.storage_dir,
            i32::from(c.is_ephemeral),
            shield_mode_to_str(c.shield_mode),
            c.user_agent_override,
        ],
    )?;
    Ok(())
}

fn exec_save_space(conn: &Connection, s: &Space) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO spaces (id, name, icon, accent_color, default_container_id, sort_order)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            icon = excluded.icon,
            accent_color = excluded.accent_color,
            default_container_id = excluded.default_container_id,
            sort_order = excluded.sort_order",
        params![
            s.id.as_uuid_string(),
            s.name,
            s.icon,
            s.accent_color,
            s.default_container_id.as_uuid_string(),
            s.sort_order,
        ],
    )?;
    Ok(())
}

fn exec_save_tab(conn: &Connection, t: &Tab) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO tabs_session (id, space_id, container_id, url, title, is_pinned, is_suspended, sort_order)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)
         ON CONFLICT(id) DO UPDATE SET
            space_id = excluded.space_id,
            container_id = excluded.container_id,
            url = excluded.url,
            title = excluded.title,
            is_pinned = excluded.is_pinned,
            is_suspended = excluded.is_suspended",
        params![
            t.id.as_uuid_string(),
            t.space_id.as_uuid_string(),
            t.container_id.as_uuid_string(),
            t.navigation.url,
            t.navigation.title,
            i32::from(t.is_pinned),
            i32::from(t.is_suspended),
        ],
    )?;
    Ok(())
}

fn exec_record_history(conn: &Connection, h: &HistoryEntry) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO history_visits (url, title, container_id, visited_at_unix_ms, visit_count)
         VALUES (?1, ?2, ?3, ?4, 1)
         ON CONFLICT(url, container_id) DO UPDATE SET
            title = excluded.title,
            visited_at_unix_ms = excluded.visited_at_unix_ms,
            visit_count = history_visits.visit_count + 1",
        params![
            h.url,
            h.title,
            h.container_id.as_uuid_string(),
            h.visited_at_unix_ms,
        ],
    )?;
    Ok(())
}

fn exec_save_shield_rule(conn: &Connection, r: &ShieldRule) -> rusqlite::Result<()> {
    let cid = r
        .container_id
        .map(|id| id.as_uuid_string())
        .unwrap_or_default();
    let domain = r.domain.trim().to_ascii_lowercase();
    if r.allowlisted {
        conn.execute(
            "INSERT INTO shield_rules (container_id, domain, allowlisted)
             VALUES (?1, ?2, 1)
             ON CONFLICT(container_id, domain) DO UPDATE SET allowlisted = 1",
            params![cid, domain],
        )?;
    } else {
        conn.execute(
            "DELETE FROM shield_rules WHERE container_id = ?1 AND domain = ?2",
            params![cid, domain],
        )?;
    }
    Ok(())
}

fn exec_save_split_layout(
    conn: &Connection,
    space_id: SpaceId,
    layout: &SplitNode,
) -> rusqlite::Result<()> {
    let Ok(json) = serde_json::to_string(layout) else {
        return Ok(());
    };
    conn.execute(
        "INSERT INTO split_layouts (space_id, layout_json)
         VALUES (?1, ?2)
         ON CONFLICT(space_id) DO UPDATE SET layout_json = excluded.layout_json",
        params![space_id.as_uuid_string(), json],
    )?;
    Ok(())
}

fn exec_save_settings(conn: &Connection, settings: &AppSettings) -> rusqlite::Result<()> {
    let Ok(json) = serde_json::to_string(settings) else {
        return Ok(());
    };
    conn.execute(
        "INSERT INTO app_settings (key, value_json)
         VALUES ('global', ?1)
         ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
        params![json],
    )?;
    Ok(())
}

fn exec_save_favicon(
    conn: &Connection,
    domain: &str,
    mime_type: &str,
    bytes: &[u8],
    updated_at_unix_ms: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO favicons (domain, mime_type, bytes, updated_at_unix_ms)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(domain) DO UPDATE SET
            mime_type = excluded.mime_type,
            bytes = excluded.bytes,
            updated_at_unix_ms = excluded.updated_at_unix_ms",
        params![domain, mime_type, bytes, updated_at_unix_ms],
    )?;
    Ok(())
}

fn exec_upsert_site_visit(
    conn: &Connection,
    domain: &str,
    url: &str,
    title: &str,
    visited_at_unix_ms: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO site_visits (domain, url, title, visit_count, last_visited, pinned)
         VALUES (?1, ?2, ?3, 1, ?4, 0)
         ON CONFLICT(domain) DO UPDATE SET
            url = excluded.url,
            title = CASE WHEN excluded.title != '' THEN excluded.title ELSE site_visits.title END,
            visit_count = site_visits.visit_count + 1,
            last_visited = excluded.last_visited",
        params![domain, url, title, visited_at_unix_ms],
    )?;
    Ok(())
}

fn exec_set_site_pinned(
    conn: &Connection,
    domain: &str,
    url: &str,
    title: &str,
    pinned: bool,
    now_unix_ms: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO site_visits (domain, url, title, visit_count, last_visited, pinned)
         VALUES (?1, ?2, ?3, 1, ?4, ?5)
         ON CONFLICT(domain) DO UPDATE SET
            url = CASE WHEN excluded.url != '' THEN excluded.url ELSE site_visits.url END,
            title = CASE WHEN excluded.title != '' THEN excluded.title ELSE site_visits.title END,
            pinned = excluded.pinned",
        params![domain, url, title, now_unix_ms, i32::from(pinned)],
    )?;
    Ok(())
}

fn parse_uuid(raw: &str) -> Result<Uuid, CoreError> {
    Uuid::parse_str(raw).map_err(|err| CoreError::Storage(format!("invalid uuid '{raw}': {err}")))
}

fn build_fts_query(raw: &str) -> String {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .filter_map(|word| {
            let clean: String = word
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-' || *c == '.')
                .collect();
            if clean.is_empty() {
                None
            } else {
                Some(format!("\"{clean}\"*"))
            }
        })
        .collect();
    tokens.join(" AND ")
}

impl StoragePort for SqliteStorage {
    fn load_session(&self) -> Result<SessionSnapshot, CoreError> {
        let conn = self
            .reader_conn
            .lock()
            .map_err(|_| CoreError::Storage(String::from("reader lock poisoned")))?;

        let mut containers = Vec::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, color, storage_dir, is_ephemeral, shield_mode, user_agent_override
                     FROM containers
                     WHERE is_ephemeral = 0",
                )
                .map_err(|e| CoreError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, i32>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, Option<String>>(6)?,
                    ))
                })
                .map_err(|e| CoreError::Storage(e.to_string()))?;

            for row in rows {
                let (id, name, color, storage_dir, is_ephemeral, shield_mode, ua) =
                    row.map_err(|e| CoreError::Storage(e.to_string()))?;
                let cid = ContainerId::from_uuid(parse_uuid(&id)?);
                containers.push(ContainerProfile {
                    id: cid,
                    name,
                    color,
                    storage_dir,
                    is_ephemeral: is_ephemeral != 0,
                    shield_mode: str_to_shield_mode(&shield_mode),
                    user_agent_override: ua,
                    fingerprint: FingerprintProfile::deterministic(cid, FingerprintTemplate::Native),
                    proxy: ProxyConfig::default(),
                });
            }
        }

        let mut spaces = Vec::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT s.id, s.name, s.icon, s.accent_color, s.default_container_id, s.sort_order
                     FROM spaces s
                     JOIN containers c ON c.id = s.default_container_id
                     WHERE c.is_ephemeral = 0
                     ORDER BY s.sort_order ASC",
                )
                .map_err(|e| CoreError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, u32>(5)?,
                    ))
                })
                .map_err(|e| CoreError::Storage(e.to_string()))?;

            for row in rows {
                let (id, name, icon, accent_color, container_id, sort_order) =
                    row.map_err(|e| CoreError::Storage(e.to_string()))?;
                spaces.push(Space {
                    id: SpaceId::from_uuid(parse_uuid(&id)?),
                    name,
                    icon,
                    accent_color,
                    default_container_id: ContainerId::from_uuid(parse_uuid(&container_id)?),
                    sort_order,
                });
            }
        }

        let mut tabs = Vec::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT t.id, t.space_id, t.container_id, t.url, t.title, t.is_pinned, t.is_suspended
                     FROM tabs_session t
                     JOIN containers c ON c.id = t.container_id
                     WHERE c.is_ephemeral = 0
                     ORDER BY t.sort_order ASC",
                )
                .map_err(|e| CoreError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, i32>(5)?,
                        row.get::<_, i32>(6)?,
                    ))
                })
                .map_err(|e| CoreError::Storage(e.to_string()))?;

            for row in rows {
                let (id, space_id, container_id, url, title, is_pinned, is_suspended) =
                    row.map_err(|e| CoreError::Storage(e.to_string()))?;
                let mut navigation = NavigationState::new(url);
                navigation.title = title;
                tabs.push(Tab {
                    id: TabId::from_uuid(parse_uuid(&id)?),
                    space_id: SpaceId::from_uuid(parse_uuid(&space_id)?),
                    container_id: ContainerId::from_uuid(parse_uuid(&container_id)?),
                    navigation,
                    is_pinned: is_pinned != 0,
                    is_suspended: is_suspended != 0,
                    is_audible: false,
                    blocked_count: 0,
                });
            }
        }

        let mut split_layouts = Vec::new();
        {
            let mut stmt = conn
                .prepare("SELECT space_id, layout_json FROM split_layouts")
                .map_err(|e| CoreError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|e| CoreError::Storage(e.to_string()))?;

            for row in rows {
                let (space_id, layout_json) = row.map_err(|e| CoreError::Storage(e.to_string()))?;
                if let Ok(node) = serde_json::from_str::<SplitNode>(&layout_json) {
                    split_layouts.push((SpaceId::from_uuid(parse_uuid(&space_id)?), node));
                }
            }
        }

        let mut shield_rules = Vec::new();
        {
            let mut stmt = conn
                .prepare("SELECT container_id, domain, allowlisted FROM shield_rules WHERE allowlisted != 0")
                .map_err(|e| CoreError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i32>(2)?,
                    ))
                })
                .map_err(|e| CoreError::Storage(e.to_string()))?;

            for row in rows {
                let (cid_str, domain, allowlisted) =
                    row.map_err(|e| CoreError::Storage(e.to_string()))?;
                let container_id = if cid_str.is_empty() {
                    None
                } else {
                    Some(ContainerId::from_uuid(parse_uuid(&cid_str)?))
                };
                shield_rules.push(ShieldRule {
                    container_id,
                    domain,
                    allowlisted: allowlisted != 0,
                });
            }
        }

        let settings = conn
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = 'global'",
                [],
                |row| row.get::<_, String>(0),
            )
            .ok()
            .and_then(|json| serde_json::from_str::<AppSettings>(&json).ok())
            .unwrap_or_default();

        Ok(SessionSnapshot {
            spaces,
            containers,
            tabs,
            split_layouts,
            shield_rules,
            settings,
        })
    }

    fn save_space(&self, space: &Space) -> Result<(), CoreError> {
        self.writer_tx
            .send(WriteOp::SaveSpace(space.clone()))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    fn save_container(&self, container: &ContainerProfile) -> Result<(), CoreError> {
        // Ephemeral containers are never persisted to disk.
        if container.is_ephemeral {
            return Ok(());
        }
        self.writer_tx
            .send(WriteOp::SaveContainer(container.clone()))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    fn delete_container(&self, container_id: ContainerId) -> Result<(), CoreError> {
        self.writer_tx
            .send(WriteOp::DeleteContainer(container_id))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    fn save_tab(&self, tab: &Tab) -> Result<(), CoreError> {
        self.writer_tx
            .send(WriteOp::SaveTab(tab.clone()))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    fn delete_tab(&self, tab_id: TabId) -> Result<(), CoreError> {
        self.writer_tx
            .send(WriteOp::DeleteTab(tab_id))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    fn record_history(&self, entry: &HistoryEntry) -> Result<(), CoreError> {
        self.writer_tx
            .send(WriteOp::RecordHistory(entry.clone()))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    fn search_history(&self, query: &str, limit: usize) -> Result<Vec<HistoryHit>, CoreError> {
        let fts_query = build_fts_query(query);
        if fts_query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        let conn = self
            .reader_conn
            .lock()
            .map_err(|_| CoreError::Storage(String::from("reader lock poisoned")))?;

        let mut stmt = conn
            .prepare(
                "SELECT h.url, h.title, h.container_id, h.visit_count
                 FROM history_fts f
                 JOIN history_visits h ON h.id = f.rowid
                 WHERE history_fts MATCH ?1
                 ORDER BY h.visit_count DESC, h.visited_at_unix_ms DESC
                 LIMIT ?2",
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;

        let rows = stmt
            .query_map(params![fts_query, limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, u64>(3)?,
                ))
            })
            .map_err(|e| CoreError::Storage(e.to_string()))?;

        let mut hits = Vec::new();
        for row in rows {
            let (url, title, container_id, visit_count) =
                row.map_err(|e| CoreError::Storage(e.to_string()))?;
            hits.push(HistoryHit {
                url,
                title,
                container_id: ContainerId::from_uuid(parse_uuid(&container_id)?),
                visit_count,
            });
        }

        Ok(hits)
    }

    fn save_shield_rule(&self, rule: &ShieldRule) -> Result<(), CoreError> {
        self.writer_tx
            .send(WriteOp::SaveShieldRule(rule.clone()))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    fn save_split_layout(&self, space_id: SpaceId, layout: &SplitNode) -> Result<(), CoreError> {
        self.writer_tx
            .send(WriteOp::SaveSplitLayout(space_id, layout.clone()))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }

    fn save_settings(&self, settings: &AppSettings) -> Result<(), CoreError> {
        self.writer_tx
            .send(WriteOp::SaveSettings(settings.clone()))
            .map_err(|err| CoreError::Storage(format!("writer channel closed: {err}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db_path(label: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("helios-storage-test-{label}-{}", Uuid::new_v4()))
            .join("helios.db")
    }

    #[test]
    fn persists_and_restores_spaces_containers_and_tabs_across_reopen() {
        let db_path = temp_db_path("session");
        let container = ContainerProfile::persistent("Work", "#2563EB");
        let ephemeral = ContainerProfile::ephemeral("Secret", "#EF4444");
        let space = Space::new("Work", "briefcase", "#2563EB", container.id, 0);
        let tab = Tab::new(space.id, container.id, "https://github.com/helios");

        {
            let storage = SqliteStorage::open(db_path.clone()).expect("open db");
            storage.save_container(&container).expect("save container");
            storage.save_container(&ephemeral).expect("ignore ephemeral");
            storage.save_space(&space).expect("save space");
            storage.save_tab(&tab).expect("save tab");
            storage
                .save_shield_rule(&ShieldRule {
                    container_id: Some(container.id),
                    domain: String::from("github.com"),
                    allowlisted: true,
                })
                .expect("save shield rule");
            let mut split = SplitNode::leaf(Some(tab.id));
            let pane_id = split.first_pane_id();
            let _ = split.split_pane(pane_id, helios_core::SplitDirection::Vertical, 0.5, None);
            storage
                .save_split_layout(space.id, &split)
                .expect("save split layout");
            storage.flush().expect("flush");
        }

        // Reopen database cleanly and verify full session restoration
        let reopened = SqliteStorage::open(db_path.clone()).expect("reopen db");
        let snap = reopened.load_session().expect("load session");
        assert_eq!(snap.containers.len(), 1);
        assert_eq!(snap.containers[0].id, container.id);
        assert_eq!(snap.spaces.len(), 1);
        assert_eq!(snap.spaces[0].id, space.id);
        assert_eq!(snap.tabs.len(), 1);
        assert_eq!(snap.tabs[0].id, tab.id);
        assert_eq!(snap.tabs[0].navigation.url, "https://github.com/helios");
        assert_eq!(snap.shield_rules.len(), 1);
        assert_eq!(snap.shield_rules[0].domain, "github.com");
        assert_eq!(snap.shield_rules[0].container_id, Some(container.id));
        assert_eq!(snap.split_layouts.len(), 1);
        assert_eq!(snap.split_layouts[0].0, space.id);
        assert_eq!(snap.split_layouts[0].1.pane_ids().len(), 2);

        drop(reopened);
        if let Some(dir) = db_path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn fts5_history_search_handles_diacritics_and_frequency_ranking() {
        let db_path = temp_db_path("fts5");
        let storage = SqliteStorage::open(db_path.clone()).expect("open db");
        let cid = ContainerId::new();

        for i in 0..200 {
            storage
                .record_history(&HistoryEntry {
                    url: format!("https://docs.example.com/page-{i}"),
                    title: format!("Documentación técnica de Rust #{i}"),
                    container_id: cid,
                    visited_at_unix_ms: 1_700_000_000_000 + i,
                })
                .expect("record");
        }

        // Visit one entry twice so it ranks first
        for bump in 0..2 {
            storage
                .record_history(&HistoryEntry {
                    url: String::from("https://rust-lang.org/learn"),
                    title: String::from("Programación en Rust — Guía Oficial"),
                    container_id: cid,
                    visited_at_unix_ms: 1_700_000_999_000 + bump,
                })
                .expect("record popular");
        }

        storage.flush().expect("flush");

        let hits = storage
            .search_history("programacion rust", 5)
            .expect("fts5 search");
        assert!(!hits.is_empty());
        assert_eq!(hits[0].url, "https://rust-lang.org/learn");
        assert_eq!(hits[0].visit_count, 2);

        drop(storage);
        if let Some(dir) = db_path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn persists_and_loads_cached_favicons_by_domain() {
        let db_path = temp_db_path("favicons");
        let storage = SqliteStorage::open(db_path.clone()).expect("open db");
        let fake_png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3];

        storage
            .save_favicon("GitHub.com", "image/png", fake_png.clone())
            .expect("save favicon");
        storage.flush().expect("flush");

        let map = storage.load_all_favicons().expect("load favicons");
        assert_eq!(map.get("github.com"), Some(&fake_png));

        drop(storage);
        if let Some(dir) = db_path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn site_visits_rotates_by_frequency_and_keeps_pinned_first() {
        let db_path = temp_db_path("site_visits");
        let storage = SqliteStorage::open(db_path.clone()).expect("open db");

        storage
            .upsert_site_visit("rust-lang.org", "https://rust-lang.org", "Rust", 100)
            .expect("visit 1");
        storage
            .upsert_site_visit("github.com", "https://github.com", "GitHub", 200)
            .expect("visit 2");
        storage
            .upsert_site_visit("github.com", "https://github.com", "GitHub", 300)
            .expect("visit 3");
        storage
            .set_site_pinned("docs.rs", "https://docs.rs", "Rust Docs", true)
            .expect("pin");
        storage.flush().expect("flush");

        let top = storage.load_top_sites(6).expect("load top sites");
        assert_eq!(top.len(), 3);
        assert_eq!(top[0].domain, "docs.rs");
        assert!(top[0].pinned);
        assert_eq!(top[1].domain, "github.com");
        assert_eq!(top[1].visit_count, 2);
        assert_eq!(top[2].domain, "rust-lang.org");

        drop(storage);
        if let Some(dir) = db_path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
