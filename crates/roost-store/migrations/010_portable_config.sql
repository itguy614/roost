CREATE TABLE portable_attachments (
    project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
    data TEXT NOT NULL
) WITHOUT ROWID;
PRAGMA user_version = 10;
