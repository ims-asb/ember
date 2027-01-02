# SPDX-License-Identifier: AGPL-3.0-only
# Copyright (C) Ember contributors. See LICENSE.
@tool
extends EditorPlugin
## Uses the real editor the way a person or a program would, then reads what the
## real `ember` logged. Started by run.py, in a copy of tests/game.
##
## Key and mouse events go in where the operating system's do
## (Input.parse_input_event), so they take the same way through the editor.

const SCRIPT := "res://secret_player.gd"
const SCENE := "res://secret_level.tscn"

var ember_command := OS.get_environment("EMBER_TEST_COMMAND")
var ember_plugin: Node
var failed := 0
var entries_seen := 0


func _enter_tree() -> void:
	run.call_deferred()


func run() -> void:
	# Godot 4.3 and 4.4 ask before reloading a script that changed on disk, and a
	# dialog left open takes every key and click after it.
	EditorInterface.get_editor_settings().set_setting(
		"text_editor/behavior/files/auto_reload_scripts_on_external_change", true
	)
	await seconds(3)
	close_dialogs(get_tree().root)
	for node in get_parent().get_children():
		if (
			node.get_script() != null
			and node.get_script().resource_path.ends_with("ember/plugin.gd")
		):
			ember_plugin = node
	check("the plugin is on", ember_plugin != null)
	if ember_plugin != null:
		await scripts()
		await scenes()
		await plays()
		await settings()
		private()
	print("editor: %s" % ("ok" if failed == 0 else "%d failed" % failed))
	get_tree().quit(mini(failed, 1))


# ---- scenarios ----


func scripts() -> void:
	EditorInterface.set_main_screen_editor("Script")
	EditorInterface.edit_script(load(SCRIPT))
	await seconds(1)
	var code := code_edit()

	await type("var a = 1\n")
	await save_script()
	var edit := await expect("typing in a script", "human_edit")
	check("the edit says godot", edit.get("tool") == "godot")
	check("the edit claims no size", not edit.has("diff"))
	check("the project is the folder", edit.get("project") == "game")

	await save_script()
	await expect("saving again with no change", "")

	await type("\n\n")
	await save_script()
	await expect("typing only blank lines", "")

	code.insert_text_at_caret("var by_an_add_on = 2\n")
	await seconds(0.2)
	await save_script()
	await expect("text put in by an add-on", "")

	# A comment, so that the script still parses.
	key(KEY_NUMBERSIGN, "#")
	code.insert_text_at_caret(" by_an_add_on_during_a_key\n")
	await seconds(0.2)
	await save_script()
	await expect("text put in by an add-on during a key press", "")

	DisplayServer.clipboard_set("var pasted_line = 4\n")
	await shortcut(KEY_V)
	await save_script()
	await expect("a paste", "")

	var text := FileAccess.get_file_as_string(SCRIPT)
	write(SCRIPT, text + "\nvar by_a_tool_outside_godot = 5\n")
	EditorInterface.get_resource_filesystem().scan()
	# What the operating system's "you are back" does.
	get_tree().root.propagate_notification(NOTIFICATION_APPLICATION_FOCUS_IN)
	await seconds(2)
	await save_script()
	await expect("a file changed outside Godot", "")

	await type("var b = 6\n")
	await save_script()
	await expect("typing after that", "human_edit")


func scenes() -> void:
	EditorInterface.open_scene_from_path(SCENE)
	EditorInterface.set_main_screen_editor("2D")
	await seconds(1)

	await seconds(1.5)
	move_node(Vector2(10, 10))
	EditorInterface.save_scene()
	await expect("a scene changed by an add-on", "")

	await click()
	move_node(Vector2(20, 20))
	EditorInterface.save_scene()
	await expect("a scene changed with the mouse", "human_edit")

	EditorInterface.save_scene()
	await expect("a scene saved with no change", "")

	await click()
	EditorInterface.save_scene()
	await expect("a click that changes nothing", "")


func plays() -> void:
	await seconds(3.5)
	EditorInterface.play_main_scene()
	await seconds(3)
	EditorInterface.stop_playing_scene()
	await expect("a play started by an add-on", "")

	await press(KEY_F5)
	await seconds(3)
	check("F5 plays the game", EditorInterface.is_playing_scene())
	await press(KEY_F8)
	var play := await expect("a play started with F5", "test_run")
	var secs: int = play.get("diff", {}).get("secs", 0)
	check("the play lasted 2 to 6 seconds, not %d" % secs, secs >= 2 and secs <= 6)


func settings() -> void:
	EditorInterface.set_main_screen_editor("Script")
	EditorInterface.edit_script(load(SCRIPT))
	await seconds(1)

	ember(["pause"])
	await type("var c = 7\n")
	await save_script()
	await expect("typing while paused", "")
	ember(["resume"])

	ember(["exclude", ProjectSettings.globalize_path("res://").trim_suffix("/")])
	await type("var d = 8\n")
	await save_script()
	await expect("typing in an excluded folder", "")
	ember(["include", ProjectSettings.globalize_path("res://").trim_suffix("/")])

	ember(["auto", "on", "hand-edits"])
	await type("var e = 9\n")
	await save_script()
	await expect("typing with hand-edits on and no AI tool used here", "human_edit")
	# What a hook of an AI tool notes, so that Ember's watcher looks here.
	var notes := OS.get_environment("EMBER_DIR").path_join("hand-edits")
	DirAccess.make_dir_recursive_absolute(notes)
	var note := notes.path_join("test.json")
	var root := ProjectSettings.globalize_path("res://").trim_suffix("/")
	var now := int(Time.get_unix_time_from_system())
	write(note, JSON.stringify({"root": root, "last_ai": now, "running": {}}))
	await type("var g = 11\n")
	await save_script()
	await expect("typing while Ember watches the files itself", "")
	DirAccess.remove_absolute(note)
	ember(["auto", "off", "hand-edits"])

	await type("var f = 10\n")
	await save_script()
	await expect("typing with everything back to normal", "human_edit")


func private() -> void:
	var folder := OS.get_environment("EMBER_DIR")
	for file in DirAccess.get_files_at(folder):
		var text := FileAccess.get_file_as_string(folder.path_join(file))
		for secret in ["secret_player", "secret_level", "SecretNode", "var a", "by_an_add_on"]:
			check("no %s in %s" % [secret, file], not text.contains(secret))


# ---- a person ----


## Such as the one a newer Godot opens to upgrade an older project.
func close_dialogs(node: Node) -> void:
	for child in node.get_children(true):
		close_dialogs(child)
	if node is AcceptDialog and node.visible:
		print("closed a dialog: %s" % node.title)
		node.hide()


func code_edit() -> CodeEdit:
	return EditorInterface.get_script_editor().get_current_editor().get_base_editor() as CodeEdit


func type(text: String) -> void:
	var code := code_edit()
	code.grab_focus()
	code.set_caret_line(code.get_line_count() - 1)
	code.set_caret_column(code.get_line(code.get_caret_line()).length())
	for letter in text:
		if letter == "\n":
			# Close the suggestion list first, or Enter would accept from it.
			code.cancel_code_completion()
			key(KEY_ENTER, "")
		else:
			key(OS.find_keycode_from_string(letter.to_upper()), letter)
		await get_tree().process_frame
		await get_tree().process_frame


func key(code: Key, letter: String, ctrl := false, alt := false) -> void:
	for pressed: bool in [true, false]:
		var event := InputEventKey.new()
		event.keycode = code
		event.physical_keycode = code
		event.unicode = letter.unicode_at(0) if letter != "" else 0
		event.ctrl_pressed = ctrl
		event.alt_pressed = alt
		event.pressed = pressed
		Input.parse_input_event(event)
	# Handled now, so that what a test does next comes after the key.
	Input.flush_buffered_events()


func press(code: Key) -> void:
	key(code, "")
	await seconds(0.2)


func shortcut(code: Key) -> void:
	key(code, "", true)
	await seconds(0.2)


func save_script() -> void:
	key(KEY_S, "", true, true)
	await seconds(0.3)


func click() -> void:
	for pressed: bool in [true, false]:
		var event := InputEventMouseButton.new()
		event.button_index = MOUSE_BUTTON_LEFT
		event.position = Vector2(2, 2)
		event.global_position = event.position
		event.pressed = pressed
		Input.parse_input_event(event)
	await get_tree().process_frame
	await get_tree().process_frame


func move_node(to: Vector2) -> void:
	var node := EditorInterface.get_edited_scene_root() as Node2D
	var undo := get_undo_redo()
	undo.create_action("Move")
	undo.add_do_property(node, "position", to)
	undo.add_undo_property(node, "position", node.position)
	undo.commit_action()


# ---- checks ----


func seconds(count: float) -> void:
	await get_tree().create_timer(count).timeout


func write(path: String, text: String) -> void:
	var file := FileAccess.open(path, FileAccess.WRITE)
	file.store_string(text)
	file.close()


func ember(args: PackedStringArray) -> void:
	var output := []
	var code := OS.execute(ember_command, args, output, true)
	check("ember %s: %s" % [" ".join(args), "".join(output)], code == 0)


func check(what: String, ok: bool) -> void:
	if not ok:
		failed += 1
		printerr("FAILED: " + what)


## Waits, then checks that exactly one event of this kind was logged since the
## last call, or none for "". Returns it.
func expect(what: String, kind: String) -> Dictionary:
	await seconds(2)
	var new := []
	var ledger := OS.get_environment("EMBER_DIR").path_join("ledger.jsonl")
	var lines := PackedStringArray()
	if FileAccess.file_exists(ledger):
		lines = FileAccess.get_file_as_string(ledger).split("\n", false)
	for line in lines.slice(entries_seen):
		new.append(JSON.parse_string(line).event)
	entries_seen = lines.size()
	var kinds := new.map(func(event: Dictionary) -> String: return event.kind)
	check("%s: logged %s" % [what, kinds], kinds == ([] if kind == "" else [kind]))
	print("checked: %s" % what)
	# The plugin waits 15 to 35 seconds between edits. Don't wait for that.
	ember_plugin.evidence._next_edit = -INF
	return new[0] if new.size() == 1 else {}
