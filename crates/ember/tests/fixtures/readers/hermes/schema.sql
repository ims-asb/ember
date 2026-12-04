CREATE TABLE sessions (id TEXT PRIMARY KEY, source TEXT, created_source TEXT, cwd TEXT,
    model_config TEXT, parent_session_id TEXT);
CREATE TABLE messages (id INTEGER PRIMARY KEY, session_id TEXT, role TEXT, content TEXT,
    tool_calls TEXT, timestamp REAL, display_kind TEXT, _compressed_summary INTEGER,
    message_uid TEXT);
INSERT INTO sessions (id, source, cwd, model_config) VALUES ('s1', 'cli', '/w/game', '{}');
