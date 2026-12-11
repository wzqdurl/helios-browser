CREATE TABLE IF NOT EXISTS containers (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    color TEXT NOT NULL,
    storage_dir TEXT,
    is_ephemeral INTEGER NOT NULL DEFAULT 0,
    shield_mode TEXT NOT NULL DEFAULT 'standard',
    user_agent_override TEXT
);

CREATE TABLE IF NOT EXISTS spaces (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    icon TEXT NOT NULL,
    accent_color TEXT NOT NULL,
    default_container_id TEXT NOT NULL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY (default_container_id) REFERENCES containers(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS tabs_session (
    id TEXT PRIMARY KEY NOT NULL,
    space_id TEXT NOT NULL,
    container_id TEXT NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    is_pinned INTEGER NOT NULL DEFAULT 0,
    is_suspended INTEGER NOT NULL DEFAULT 0,
    sort_order INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY (space_id) REFERENCES spaces(id) ON DELETE CASCADE,
    FOREIGN KEY (container_id) REFERENCES containers(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS split_layouts (
    space_id TEXT PRIMARY KEY NOT NULL,
    layout_json TEXT NOT NULL,
    FOREIGN KEY (space_id) REFERENCES spaces(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS history_visits (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    container_id TEXT NOT NULL,
    visited_at_unix_ms INTEGER NOT NULL,
    visit_count INTEGER NOT NULL DEFAULT 1,
    UNIQUE(url, container_id)
);

CREATE INDEX IF NOT EXISTS idx_history_visited_at ON history_visits(visited_at_unix_ms DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS history_fts USING fts5(
    url,
    title,
    content='history_visits',
    content_rowid='id',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS history_visits_ai AFTER INSERT ON history_visits BEGIN
    INSERT INTO history_fts(rowid, url, title) VALUES (new.id, new.url, new.title);
END;

CREATE TRIGGER IF NOT EXISTS history_visits_ad AFTER DELETE ON history_visits BEGIN
    INSERT INTO history_fts(history_fts, rowid, url, title)
    VALUES ('delete', old.id, old.url, old.title);
END;

CREATE TRIGGER IF NOT EXISTS history_visits_au AFTER UPDATE ON history_visits BEGIN
    INSERT INTO history_fts(history_fts, rowid, url, title)
    VALUES ('delete', old.id, old.url, old.title);
    INSERT INTO history_fts(rowid, url, title) VALUES (new.id, new.url, new.title);
END;

CREATE TABLE IF NOT EXISTS shield_rules (
    container_id TEXT NOT NULL,
    domain TEXT NOT NULL,
    allowlisted INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (container_id, domain)
);

CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY NOT NULL,
    value_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS favicons (
    domain TEXT PRIMARY KEY NOT NULL,
    mime_type TEXT NOT NULL,
    bytes BLOB NOT NULL,
    updated_at_unix_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS site_visits (
    domain TEXT PRIMARY KEY NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    visit_count INTEGER NOT NULL DEFAULT 1,
    last_visited INTEGER NOT NULL,
    pinned INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_site_visits_rank
    ON site_visits(pinned DESC, visit_count DESC, last_visited DESC);

CREATE TABLE IF NOT EXISTS bookmarks (
    id TEXT PRIMARY KEY NOT NULL,
    profile_id TEXT NOT NULL,
    title TEXT NOT NULL,
    url TEXT NOT NULL,
    folder TEXT NOT NULL DEFAULT '',
    created_at_unix_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS saved_accounts (
    profile_id TEXT NOT NULL,
    origin_url TEXT NOT NULL,
    username TEXT NOT NULL,
    browser_source TEXT NOT NULL,
    PRIMARY KEY (profile_id, origin_url, username)
);

CREATE TABLE IF NOT EXISTS site_zoom (
    domain TEXT PRIMARY KEY NOT NULL,
    zoom_percent INTEGER NOT NULL DEFAULT 100
);

CREATE TABLE IF NOT EXISTS vault_secrets (
    profile_id TEXT NOT NULL,
    secret_key TEXT NOT NULL,
    ciphertext BLOB NOT NULL,
    updated_at_unix_ms INTEGER NOT NULL,
    PRIMARY KEY (profile_id, secret_key)
);

CREATE TABLE IF NOT EXISTS site_permissions (
    domain TEXT PRIMARY KEY NOT NULL,
    camera INTEGER NOT NULL DEFAULT 0,
    microphone INTEGER NOT NULL DEFAULT 0,
    location INTEGER NOT NULL DEFAULT 0,
    notifications INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS downloads (
    id TEXT PRIMARY KEY NOT NULL,
    filename TEXT NOT NULL,
    url TEXT NOT NULL,
    target_path TEXT NOT NULL,
    size_bytes INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'completed',
    started_at_unix_ms INTEGER NOT NULL
);
