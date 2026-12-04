-- s1 is compacted into s2: s2 starts with copies of s1's rows (same message_uid)
INSERT INTO sessions (id, source, cwd, model_config, parent_session_id) VALUES ('s2', 'cli', '/w/game', '{}', 's1');
INSERT INTO messages (session_id, role, content, timestamp, message_uid) VALUES ('s1', 'user', 'add a double jump to the player', 1795082400, 'u1');
INSERT INTO messages (session_id, role, content, timestamp, message_uid) VALUES ('s1', 'assistant', 'done', 1795082460, 'u2');
INSERT INTO messages (session_id, role, content, timestamp, message_uid) VALUES ('s2', 'user', 'add a double jump to the player', 1795082400, 'u1');
INSERT INTO messages (session_id, role, content, timestamp, message_uid) VALUES ('s2', 'assistant', 'done', 1795082460, 'u2');
INSERT INTO messages (session_id, role, content, timestamp, message_uid, _compressed_summary) VALUES ('s2', 'user', 'a summary of the conversation so far', 1795082461, 'u3', 1);
INSERT INTO messages (session_id, role, content, timestamp, message_uid) VALUES ('s2', 'user', 'now make the jump higher please', 1795082700, 'u4');
INSERT INTO messages (session_id, role, content, timestamp, message_uid) VALUES ('s2', 'user', 'now make the jump higher please', 1795082700, 'u4');
INSERT INTO messages (session_id, role, content, timestamp, message_uid) VALUES ('s2', 'assistant', 'higher now', 1795082730, 'u5');
