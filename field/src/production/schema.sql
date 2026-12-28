-- Applied only to a verified independent copy of the original catalog.
CREATE TABLE ac02_profile (
 id INTEGER PRIMARY KEY CHECK (id=1), generation TEXT NOT NULL,
 revision INTEGER NOT NULL DEFAULT 1, paused INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0,1)),
 created_at TEXT NOT NULL, settings TEXT NOT NULL DEFAULT '{}'
) STRICT;
CREATE TABLE ac02_commands (
 id TEXT PRIMARY KEY, kind TEXT NOT NULL, state TEXT NOT NULL
 CHECK(state IN ('preview','running','succeeded','failed','review','cancelled','resolved')),
 revision INTEGER NOT NULL, expires INTEGER NOT NULL, input TEXT NOT NULL, proposal TEXT NOT NULL,
 digest TEXT NOT NULL, outcome TEXT, created TEXT NOT NULL, updated TEXT NOT NULL
) STRICT;
CREATE INDEX ac02_commands_state ON ac02_commands(state,updated);
CREATE TABLE ac02_steps (
 id TEXT PRIMARY KEY, command_id TEXT NOT NULL REFERENCES ac02_commands(id),
 kind TEXT NOT NULL, subject TEXT NOT NULL, state TEXT NOT NULL
 CHECK(state IN ('prepared','dispatched','verified','review','reverted','resolved')),
 intent TEXT NOT NULL, observation TEXT, created TEXT NOT NULL, updated TEXT NOT NULL
) STRICT;
CREATE INDEX ac02_steps_review ON ac02_steps(state,subject);
CREATE INDEX ac02_steps_command ON ac02_steps(command_id);
CREATE TABLE ac02_cache (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated INTEGER NOT NULL) STRICT;
CREATE TABLE ac02_rules (
 subscription_id TEXT PRIMARY KEY REFERENCES subscriptions(subscription_id),
 signature TEXT NOT NULL, definition TEXT NOT NULL, updated TEXT NOT NULL
) STRICT;
CREATE TABLE ac02_alerts (
 key TEXT PRIMARY KEY, kind TEXT NOT NULL, show_id TEXT, number INTEGER,
 detail TEXT NOT NULL, first_seen TEXT NOT NULL, updated TEXT NOT NULL, resolved TEXT
) STRICT;
CREATE INDEX ac02_runs_recent ON runs(trigger_kind,is_dry_run,ended_at);
