# SPDX-License-Identifier: AGPL-3.0-only
# Copyright (C) Ember contributors. See LICENSE.
@tool
extends EditorPlugin
## Notices when you edit scripts and scenes by hand or play your game, and tells
## the `ember` command on this computer. See README.md for what doesn't count.

const Evidence := preload("evidence.gd")
const EmberCli := preload("ember_cli.gd")
const KeepOutOfGame := preload("keep_out_of_game.gd")

const MENU := "Ember: what was counted"
## A scene change or a play counts only this soon after a key or mouse button.
## An add-on or AI tool working inside Godot does the same things without one.
const SCENE_INPUT_SECS := 1.0
const PLAY_INPUT_SECS := 3.0
const POLL_SECS := 0.5
## A longer play counts only if you touched the editor in its last two minutes:
## the plugin can't see you play, and a game can be left running.
const LONG_PLAY_SECS := 120.0

var evidence := Evidence.new()
var ember := EmberCli.new()

var _export_plugin := KeepOutOfGame.new()
# Code editor -> what is known about the keys pressed in it this frame.
var _editors := {}
# Undo history -> its version when last looked at.
var _versions := {}
var _last_input := -INF
var _last_scene_input := -INF
var _hand_play := false
var _play_start := -1.0
var _until_poll := 0.0


func _enter_tree() -> void:
	ember.setup()
	add_export_plugin(_export_plugin)
	add_tool_menu_item(MENU, _show_counts)
	resource_saved.connect(_on_resource_saved)
	scene_saved.connect(_on_scene_saved)
	get_undo_redo().history_changed.connect(_on_history_changed)
	var scripts := EditorInterface.get_script_editor()
	scripts.editor_script_changed.connect(_on_script_shown)
	_on_script_shown(scripts.get_current_script())


func _exit_tree() -> void:
	# Closing Godot closes the game too.
	_end_play()
	ember.finish()
	remove_tool_menu_item(MENU)
	remove_export_plugin(_export_plugin)
	get_undo_redo().history_changed.disconnect(_on_history_changed)
	EditorInterface.get_script_editor().editor_script_changed.disconnect(_on_script_shown)
	for code: Variant in _editors.keys():
		if is_instance_valid(code):
			code.gui_input.disconnect(_on_code_key)
			code.text_changed.disconnect(_on_code_changed)
			code.text_set.disconnect(_on_code_loaded)


static func _now() -> float:
	return Time.get_ticks_msec() / 1000.0


# ---- your hands ----


func _input(event: InputEvent) -> void:
	if event is InputEventMouseButton or event is InputEventKey:
		_note_input(event is InputEventMouseButton)


func _note_input(mouse: bool) -> void:
	_last_input = _now()
	# Typing code while an AI tool changes the scene must not vouch for it.
	var focused := EditorInterface.get_base_control().get_viewport().gui_get_focus_owner()
	if mouse or not focused is CodeEdit:
		_last_scene_input = _last_input


func _process(delta: float) -> void:
	# `_input` doesn't see Godot's other windows (a color picker, a floating
	# script editor). This does.
	if Input.is_anything_pressed():
		_note_input(Input.get_mouse_button_mask() != 0)
	_until_poll -= delta
	if _until_poll <= 0.0:
		_until_poll = POLL_SECS
		_watch_play()
		ember.poll()


# ---- scripts ----


func _on_script_shown(script: Script) -> void:
	var shown := EditorInterface.get_script_editor().get_current_editor()
	if script == null or shown == null:
		return
	var code := shown.get_base_editor() as CodeEdit
	if code == null:
		return
	if not _editors.has(code):
		code.gui_input.connect(_on_code_key.bind(code))
		code.text_changed.connect(_on_code_changed.bind(code))
		code.text_set.connect(_on_code_loaded.bind(code))
		code.tree_exiting.connect(func() -> void: _editors.erase(code), CONNECT_ONE_SHOT)
	_editors[code] = {
		"script": script, "frame": -10, "keys": 0, "enters": 0, "lines": 0, "length": 0
	}


func _on_code_key(event: InputEvent, code: CodeEdit) -> void:
	var key := event as InputEventKey
	if key == null or not key.pressed:
		return
	# Shortcuts (paste, undo, save) are not typing. Alt with Ctrl is how some
	# keyboards type { and @, so those count only when they type a character.
	# Ctrl+Alt+S saves a script, and saving trims lines, which would look typed.
	if key.is_command_or_control_pressed() and (not key.alt_pressed or key.unicode == 0):
		return
	var known: Dictionary = _editors[code]
	var frame := Engine.get_process_frames()
	if known.frame != frame:
		known.frame = frame
		known.keys = 0
		known.enters = 0
		known.lines = code.get_line_count()
		known.length = code.get_line(code.get_caret_line()).length()
	known.keys += 1
	if key.keycode in [KEY_ENTER, KEY_KP_ENTER]:
		known.enters += 1


func _on_code_changed(code: CodeEdit) -> void:
	var known: Dictionary = _editors[code]
	# Godot reports the change at the end of the frame the key came in.
	if Engine.get_process_frames() - known.frame > 1:
		return
	var typed := Evidence.is_typed(
		known.keys,
		known.enters,
		known.lines,
		known.length,
		code.get_line_count(),
		code.get_line(code.get_caret_line()).length()
	)
	known.keys = 0
	known.frame = -10
	if typed:
		evidence.hand_change(_file_of(known.script), _now())


## The whole text was replaced: the file changed on disk, or a program did it.
func _on_code_loaded(code: CodeEdit) -> void:
	evidence.discard(_file_of(_editors[code].script))


func _on_resource_saved(resource: Resource) -> void:
	# A scene's own parts are saved with it, and count with it.
	if resource is Script and not resource.resource_path.contains("::"):
		_on_file_saved(resource.resource_path)


## A script inside a scene is saved in the scene's file.
static func _file_of(script: Script) -> String:
	return script.resource_path.get_slice("::", 0)


# ---- scenes ----


func _on_history_changed() -> void:
	var root := EditorInterface.get_edited_scene_root()
	if root == null:
		return
	var id := get_undo_redo().get_object_history_id(root)
	var version := get_undo_redo().get_history_undo_redo(id).get_version()
	if _versions.get(id, 1) == version:
		return
	_versions[id] = version
	if _now() - _last_scene_input <= SCENE_INPUT_SECS:
		evidence.hand_change(root.scene_file_path, _now())


func _on_scene_saved(path: String) -> void:
	var root := EditorInterface.get_edited_scene_root()
	if root != null and root.scene_file_path == path:
		evidence.rename("", path)
	_on_file_saved(path)


func _on_file_saved(path: String) -> void:
	if evidence.saved(path, _now()):
		ember.human_edit()


# ---- playing the game ----


## Godot calls this right before it runs the game.
func _build() -> bool:
	_end_play()
	_hand_play = _now() - _last_input <= PLAY_INPUT_SECS
	return true


func _watch_play() -> void:
	var playing := EditorInterface.is_playing_scene()
	if playing and _hand_play and _play_start < 0.0:
		_play_start = _now()
	elif not playing and _play_start >= 0.0:
		_end_play()


func _end_play() -> void:
	if _play_start >= 0.0:
		var secs := _now() - _play_start
		if secs <= LONG_PLAY_SECS or _now() - _last_input <= LONG_PLAY_SECS:
			ember.test_run(ceili(secs))
	_play_start = -1.0
	_hand_play = false


# ---- Project > Tools ----


func _show_counts() -> void:
	var sent := ember.sent
	print("Ember since Godot started: %d edits, %d plays sent." % [sent.human_edit, sent.test_run])
	if ember.skipped_for_hand_edits > 0:
		print(
			(
				"%d edits left to `ember auto on hand-edits`, which was watching."
				% ember.skipped_for_hand_edits
			)
		)
	if not ember.problem.is_empty():
		print("Problem: " + ember.problem)
	print("`ember status` says if Ember is paused. `ember explain` says what each one earned.")
