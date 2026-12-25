CREATE TABLE IF NOT EXISTS auto_purges (
    id SERIAL PRIMARY KEY,
    guild_id TEXT NOT NULL,
    channel_id TEXT NOT NULL UNIQUE,
    interval_seconds BIGINT NOT NULL,
    purge_type TEXT,
    next_run BIGINT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_auto_purges_next_run ON auto_purges (next_run);
CREATE INDEX IF NOT EXISTS idx_auto_purges_guild_id ON auto_purges (guild_id);
