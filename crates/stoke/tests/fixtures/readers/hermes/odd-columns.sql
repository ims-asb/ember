-- rows a newer or damaged Hermes could write; the good rows after them must still be read
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', NULL, 'no role at all', 1795082401);
INSERT INTO messages (session_id, role, content, timestamp) VALUES (NULL, 'user', 'no session at all', 1795082402);
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'user', NULL, 1795082403);
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'user', 'time stored as text', '2026-11-19 10:00:30');
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'user', 'time missing entirely', NULL);
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'user', 'time in milliseconds', 1795082405000);
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'user', 'negative time', -5);
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'user', 'integer time', 1795082460);
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'assistant', 'done', 1795082490);
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'user', 'an ordinary prompt after the oddities', 1795082520);
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'assistant', 'done again', 1795082550);
