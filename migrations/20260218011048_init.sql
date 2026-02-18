PRAGMA journal_mode = WAL;
PRAGMA cache_size = -128000;  -- negative value to set in KB. 128 MB
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS scoreboard(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    runner_name TEXT NOT NULL,
    runner_message TEXT NOT NULL,
    race_map TEXT NOT NULL,
    race_time_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_scoreboard_race_map_race_time_ms ON scoreboard(
    race_map, 
    race_time_ms
);
