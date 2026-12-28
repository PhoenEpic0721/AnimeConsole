-- Schema-only P5 test fixture, no catalog rows or host configuration.
CREATE TABLE shows (
    show_id TEXT PRIMARY KEY,
    folder TEXT NOT NULL UNIQUE,
    romaji_title TEXT NOT NULL DEFAULT '',
    season INTEGER NOT NULL DEFAULT 1 CHECK (season >= 0),
    group_name TEXT,
    bangumi_id INTEGER,
    anidb_id INTEGER,
    anilist_id INTEGER,
    episode_offset INTEGER NOT NULL DEFAULT 0,
    cumulative_start INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    lifecycle TEXT NOT NULL DEFAULT 'active' CHECK (lifecycle IN ('active', 'archived')),
    archived_at TEXT,
    archive_reason TEXT,
    spec_json TEXT NOT NULL DEFAULT '{}',
    note TEXT NOT NULL DEFAULT '',
    extra_json TEXT NOT NULL DEFAULT '{}',
    raw_json TEXT NOT NULL DEFAULT '{}',
    source TEXT NOT NULL DEFAULT 'local',
    source_order INTEGER,
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE show_aliases (
    show_id TEXT NOT NULL REFERENCES shows(show_id) ON DELETE CASCADE,
    alias TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (show_id, alias)
);
CREATE TABLE episodes (
    show_id TEXT NOT NULL REFERENCES shows(show_id) ON DELETE CASCADE,
    season INTEGER NOT NULL CHECK (season >= 0),
    number INTEGER NOT NULL,
    kind TEXT NOT NULL DEFAULT 'main',
    episode_key TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'known',
    first_seen_at TEXT,
    updated_at TEXT NOT NULL,
    extra_json TEXT NOT NULL DEFAULT '{}',
    PRIMARY KEY (show_id, season, number, kind)
);
CREATE TABLE placements (
    show_id TEXT NOT NULL,
    season INTEGER NOT NULL,
    number INTEGER NOT NULL,
    kind TEXT NOT NULL DEFAULT 'main',
    current_source_id TEXT REFERENCES releases(source_id) ON DELETE SET NULL,
    target_path TEXT,
    volume_serial TEXT,
    file_id TEXT,
    link_state TEXT NOT NULL DEFAULT 'unknown' CHECK (link_state IN ('linked', 'unlinked', 'conflict', 'unknown')),
    nfo_state TEXT NOT NULL DEFAULT 'unknown',
    nfo_managed_hash TEXT,
    index_state TEXT NOT NULL DEFAULT 'unknown',
    index_checked_at TEXT,
    conflict INTEGER NOT NULL DEFAULT 0 CHECK (conflict IN (0, 1)),
    conflict_reason TEXT,
    source_origin TEXT NOT NULL DEFAULT 'local' CHECK (source_origin IN ('local', 'imported', 'legacy_snapshot', 'reconciled')),
    last_operation_id TEXT,
    verified_at TEXT,
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (show_id, season, number, kind),
    FOREIGN KEY (show_id, season, number, kind) REFERENCES episodes(show_id, season, number, kind) ON DELETE CASCADE
);
CREATE TABLE episode_sources (
    episode_source_id TEXT PRIMARY KEY,
    show_id TEXT NOT NULL,
    season INTEGER NOT NULL,
    number INTEGER NOT NULL,
    kind TEXT NOT NULL DEFAULT 'main',
    source_id TEXT NOT NULL REFERENCES releases(source_id) ON DELETE CASCADE,
    relation TEXT NOT NULL DEFAULT 'candidate' CHECK (relation IN ('candidate', 'winner', 'seeding_old', 'archived', 'history_pending', 'excluded')),
    reason TEXT NOT NULL DEFAULT '',
    first_seen_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    extra_json TEXT NOT NULL DEFAULT '{}',
    UNIQUE (show_id, season, number, kind, source_id),
    FOREIGN KEY (show_id, season, number, kind) REFERENCES episodes(show_id, season, number, kind) ON DELETE CASCADE
);
CREATE TABLE placement_history (
    history_id INTEGER PRIMARY KEY AUTOINCREMENT,
    show_id TEXT NOT NULL,
    season INTEGER NOT NULL,
    number INTEGER NOT NULL,
    kind TEXT NOT NULL,
    event TEXT NOT NULL,
    from_source_id TEXT,
    to_source_id TEXT,
    operation_id TEXT,
    actor TEXT NOT NULL DEFAULT 'system',
    reason TEXT NOT NULL DEFAULT '',
    detail_json TEXT NOT NULL DEFAULT '{}',
    revision INTEGER NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE metadata (
    target_type TEXT NOT NULL CHECK (target_type IN ('series', 'episode')),
    show_id TEXT NOT NULL REFERENCES shows(show_id) ON DELETE CASCADE,
    season INTEGER NOT NULL DEFAULT -1,
    number INTEGER NOT NULL DEFAULT -1,
    kind TEXT NOT NULL DEFAULT '',
    content_hash TEXT,
    managed_hash TEXT,
    source TEXT NOT NULL DEFAULT 'unknown',
    state TEXT NOT NULL DEFAULT 'unknown' CHECK (state IN ('clean', 'manual_modified', 'conflict', 'pending', 'unknown')),
    refresh_state TEXT NOT NULL DEFAULT 'idle' CHECK (refresh_state IN ('idle', 'queued', 'running', 'done', 'failed')),
    refresh_task_id TEXT,
    last_checked_at TEXT,
    last_written_at TEXT,
    extra_json TEXT NOT NULL DEFAULT '{}',
    updated_at TEXT NOT NULL,
    PRIMARY KEY (target_type, show_id, season, number, kind)
);
CREATE TABLE releases (
    source_id TEXT PRIMARY KEY,
    source_kind TEXT NOT NULL DEFAULT 'qb' CHECK (source_kind IN ('qb', 'local_archive', 'external')),
    torrent_hash TEXT,
    relative_path TEXT NOT NULL,
    volume_serial TEXT,
    file_id TEXT,
    show_id TEXT REFERENCES shows(show_id) ON DELETE SET NULL,
    season INTEGER,
    number INTEGER,
    kind TEXT NOT NULL DEFAULT 'main',
    parse_status TEXT NOT NULL DEFAULT 'unknown' CHECK (parse_status IN ('parsed', 'ambiguous', 'rejected', 'unparsed', 'unknown')),
    parse_json TEXT NOT NULL DEFAULT '{}',
    size_bytes INTEGER CHECK (size_bytes IS NULL OR size_bytes >= 0),
    availability TEXT NOT NULL DEFAULT 'unknown' CHECK (availability IN ('seeding', 'downloading', 'completed', 'missing', 'archived', 'unknown')),
    last_checked_at TEXT,
    extra_json TEXT NOT NULL DEFAULT '{}',
    raw_json TEXT NOT NULL DEFAULT '{}',
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (source_kind, torrent_hash, relative_path)
);
CREATE TABLE runs (
    run_id TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    build_id TEXT NOT NULL DEFAULT 'unknown',
    trigger_kind TEXT NOT NULL DEFAULT 'sync',
    is_dry_run INTEGER NOT NULL DEFAULT 0 CHECK (is_dry_run IN (0, 1)),
    status TEXT NOT NULL DEFAULT 'running',
    stage TEXT NOT NULL DEFAULT 'init',
    started_at TEXT NOT NULL,
    ended_at TEXT,
    heartbeat_at TEXT NOT NULL,
    counts_json TEXT NOT NULL DEFAULT '{}',
    changed_items INTEGER NOT NULL DEFAULT 0 CHECK (changed_items >= 0),
    error_category TEXT,
    error_message TEXT,
    affected_show_ids_json TEXT NOT NULL DEFAULT '[]',
    revision INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL
);
CREATE TABLE subscriptions (
    subscription_id TEXT PRIMARY KEY,
    show_id TEXT NOT NULL REFERENCES shows(show_id) ON DELETE RESTRICT,
    source_key TEXT NOT NULL DEFAULT '',
    rule_name TEXT NOT NULL DEFAULT '',
    feed_ref TEXT NOT NULL DEFAULT '',
    subgroup TEXT,
    spec_json TEXT NOT NULL DEFAULT '{}',
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    status TEXT NOT NULL DEFAULT 'draft',
    extra_json TEXT NOT NULL DEFAULT '{}',
    raw_json TEXT NOT NULL DEFAULT '{}',
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (show_id, source_key, rule_name)
);
CREATE TABLE visibility_intents (
    scope TEXT NOT NULL CHECK (scope IN ('show', 'episode')),
    show_id TEXT NOT NULL REFERENCES shows(show_id) ON DELETE CASCADE,
    season INTEGER NOT NULL DEFAULT -1,
    number INTEGER NOT NULL DEFAULT -1,
    kind TEXT NOT NULL DEFAULT '',
    hidden INTEGER NOT NULL DEFAULT 1 CHECK (hidden IN (0, 1)),
    reason TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    PRIMARY KEY (scope, show_id, season, number, kind)
);
CREATE TABLE operations (
    operation_id TEXT PRIMARY KEY,
    idempotency_key TEXT NOT NULL UNIQUE,
    plan_id TEXT REFERENCES plans(plan_id) ON DELETE SET NULL,
    operation_type TEXT NOT NULL,
    scope_json TEXT NOT NULL DEFAULT '{}',
    scope_hash TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'planned' CHECK (status IN ('planned', 'running', 'succeeded', 'partial', 'failed', 'cancelled', 'interrupted', 'unknown', 'reconciled')),
    plan_hash TEXT,
    input_revision INTEGER,
    request_json TEXT NOT NULL DEFAULT '{}',
    result_json TEXT NOT NULL DEFAULT '{}',
    error_code TEXT,
    error_message TEXT,
    next_retry_at TEXT,
    source TEXT NOT NULL DEFAULT 'local',
    revision INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    started_at TEXT,
    ended_at TEXT,
    updated_at TEXT NOT NULL
);
CREATE TABLE operation_steps (
    step_id TEXT PRIMARY KEY,
    operation_id TEXT NOT NULL REFERENCES operations(operation_id) ON DELETE CASCADE,
    step_order INTEGER NOT NULL,
    step_key TEXT NOT NULL,
    step_kind TEXT NOT NULL,
    target_json TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'running', 'succeeded', 'failed', 'skipped', 'unknown', 'rolled_back')),
    attempt_count INTEGER NOT NULL DEFAULT 0 CHECK (attempt_count >= 0),
    max_attempts INTEGER NOT NULL DEFAULT 1 CHECK (max_attempts >= 1),
    external_ref TEXT,
    request_digest TEXT,
    result_json TEXT NOT NULL DEFAULT '{}',
    error_code TEXT,
    error_message TEXT,
    next_retry_at TEXT,
    started_at TEXT,
    ended_at TEXT,
    updated_at TEXT NOT NULL,
    UNIQUE (operation_id, step_key)
);
CREATE INDEX ix_episode_sources_source ON episode_sources(source_id);
CREATE INDEX ix_operations_plan ON operations(plan_id);
CREATE INDEX ix_operations_status ON operations(status, updated_at);
CREATE INDEX ix_placement_history_ep ON placement_history(show_id, season, number, kind, history_id);
CREATE INDEX ix_placements_source ON placements(current_source_id);
CREATE INDEX ix_releases_episode ON releases(show_id, season, number, kind);
CREATE INDEX ix_releases_file_identity ON releases(volume_serial, file_id);
CREATE INDEX ix_runs_started ON runs(started_at DESC);
CREATE INDEX ix_runs_status ON runs(status, is_dry_run);
CREATE INDEX ix_steps_op_order ON operation_steps(operation_id, step_order);
CREATE UNIQUE INDEX ux_episodes_key ON episodes(show_id, episode_key);
CREATE UNIQUE INDEX ux_releases_local_file ON releases(source_id, relative_path) WHERE torrent_hash IS NULL;
CREATE UNIQUE INDEX ux_releases_qb_file ON releases(torrent_hash, relative_path) WHERE torrent_hash IS NOT NULL;
CREATE UNIQUE INDEX ux_shows_bangumi_active
    ON shows(bangumi_id) WHERE bangumi_id IS NOT NULL AND lifecycle = 'active';
