INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'user', 'добавь двойной прыжок 🎮 в игру', 1795082401);
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'assistant', 'готово', 1795082430);
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'user', 'プレイヤーに二段ジャンプを追加して', 1795082460);
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'user', 'embedded' || char(0) || 'nul and' || char(9) || 'tab', 1795082490);
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'user', char(0) || 'json:' || '[{"type":"text","text":"multimodal prompt with 🎮 text"},{"type":"image_url","image_url":{"url":"data:x"}}]', 1795082520);
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'user', char(0) || 'json:' || '[{"type":"text","text":"half an emoji \ud83d inside a json part"}]', 1795082550);
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'user', char(0) || 'json:' || '{broken json', 1795082580);
INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'assistant', 'ok', 1795082600);
