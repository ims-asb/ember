# SPDX-License-Identifier: AGPL-3.0-only
# Copyright (C) Ember contributors. See LICENSE.
@tool
extends RefCounted
## Runs the installed `ember` command. Nothing else in the plugin talks to Ember.
##
## Only `ember --version`, `ember auto` (to read one setting) and `ember event`
## are ever run, with no file name, path or project name in the arguments. `ember` works out the
## project from the folder Godot runs in, and it is `ember` that obeys
## `ember pause` and `ember exclude`.

enum HandEdits { OFF, ON, UNKNOWN }

const TOOL := "godot"
## Where to find `ember` if it isn't in a usual place. It is an editor setting,
## not a project one, so a project you download can't point it somewhere else.
const SETTING := "ember/command"
const NOT_FOUND := "the `ember` command was not found. Install Ember, or set it in Editor Settings."
const WRONG_FOLDER := "nothing is counted: open this project from Godot's project manager."
const CANT_TELL := "edits are not counted: `ember auto` doesn't say if hand-edits is on."

var sent := {"human_edit": 0, "test_run": 0}
var skipped_for_hand_edits := 0
var problem := ""

var _command := ""
# The background task that is running: looking for `ember`, or asking it a setting.
var _task := -1
var _running: Array[int] = []


func setup() -> void:
	var settings := EditorInterface.get_editor_settings()
	if not settings.has_setting(SETTING):
		settings.set_setting(SETTING, "")
	settings.set_initial_value(SETTING, "", false)
	settings.add_property_info(
		{"name": SETTING, "type": TYPE_STRING, "hint": PROPERTY_HINT_GLOBAL_FILE}
	)
	if _runs_in_project():
		_task = WorkerThreadPool.add_task(_find.bind(str(settings.get_setting(SETTING))))
	else:
		_complain(WRONG_FOLDER)


func command() -> String:
	return _command


func _find(chosen: String) -> void:
	for path in candidates(chosen):
		var output := []
		if OS.execute(path, ["--version"], output) == 0 and is_version("".join(output)):
			_after_find.call_deferred(path)
			return
	_after_find.call_deferred("")


func _after_find(path: String) -> void:
	if not _task_done():
		return
	_command = path
	if path.is_empty():
		_complain(NOT_FOUND)


## Ember.js, a web framework, has a command with the same name.
static func is_version(output: String) -> bool:
	return RegEx.create_from_string("^ember \\d+\\.\\d+").search(output) != null


## Every place `ember` may be, best first.
static func candidates(chosen: String) -> PackedStringArray:
	var found := PackedStringArray()
	if not chosen.is_empty():
		if FileAccess.file_exists(chosen):
			found.append(chosen)
		return found
	var windows := OS.get_name() == "Windows"
	var folders := OS.get_environment("PATH").split(";" if windows else ":", false)
	# An app started from the desktop often doesn't get the terminal's PATH.
	if windows:
		folders.append(OS.get_environment("LOCALAPPDATA").path_join("Ember/bin"))
		folders.append(OS.get_environment("USERPROFILE").path_join(".cargo/bin"))
	else:
		for folder in [".local/bin", ".cargo/bin"]:
			folders.append(OS.get_environment("HOME").path_join(folder))
		folders.append_array(["/usr/local/bin", "/opt/homebrew/bin"])
	for folder in folders:
		var path := folder.path_join("ember.exe" if windows else "ember")
		# A relative entry in PATH would mean a file inside the project.
		if folder.is_absolute_path() and FileAccess.file_exists(path):
			found.append(path)
	return found


## You played the game for `secs` seconds.
func test_run(secs: int) -> void:
	if not _command.is_empty():
		_start("test_run", ["--secs", str(maxi(secs, 1))])


## You edited a script or scene. Not sent while `ember auto on hand-edits` is
## on: Ember then watches the files itself, and would log the same edit again.
func human_edit() -> void:
	if _command.is_empty() or _task != -1:
		return
	_task = WorkerThreadPool.add_task(_check_hand_edits)


func _check_hand_edits() -> void:
	var output := []
	var code := OS.execute(_command, ["auto"], output)
	_after_check.call_deferred(read_hand_edits(code, "".join(output)))


## What `ember auto` says about hand edits.
static func read_hand_edits(code: int, output: String) -> HandEdits:
	if code == 0:
		for line in output.split("\n"):
			var words := line.split(" ", false)
			if words.size() > 1 and words[0] == "hand-edits":
				if words[1] == "on":
					return HandEdits.ON
				if words[1] == "off":
					return HandEdits.OFF
	return HandEdits.UNKNOWN


func _after_check(hand_edits: HandEdits) -> void:
	if not _task_done():
		return
	match hand_edits:
		HandEdits.OFF:
			_start("human_edit", [])
		HandEdits.ON:
			skipped_for_hand_edits += 1
		HandEdits.UNKNOWN:
			_complain(CANT_TELL)


func _start(kind: String, extra: Array) -> void:
	var args := PackedStringArray(["event", kind, "--tool", TOOL])
	args.append_array(PackedStringArray(extra))
	# `ember event human_edit` sizes an edit by everything that changed in the
	# repository since the last one, so lines an AI tool wrote would be logged as
	# yours. Until `ember` can be told the size, an edit goes in with none:
	# without a repository to look at, `ember` leaves the size out.
	var hide_git := kind == "human_edit"
	var had := OS.has_environment("GIT_DIR")
	var before := OS.get_environment("GIT_DIR")
	if hide_git:
		OS.set_environment("GIT_DIR", _command.path_join("size-unknown"))
	var pid := OS.create_process(_command, args)
	if hide_git:
		if had:
			OS.set_environment("GIT_DIR", before)
		else:
			OS.unset_environment("GIT_DIR")
	if pid == -1:
		_complain("couldn't start `ember`.")
	else:
		sent[kind] += 1
		_running.append(pid)


## Look at the commands that finished. Called now and then by the plugin.
func poll() -> void:
	for pid in _running.duplicate():
		if OS.is_process_running(pid):
			continue
		_running.erase(pid)
		if OS.get_process_exit_code(pid) != 0:
			_complain("`ember` couldn't log an event. Run `ember doctor` in a terminal.")


func finish() -> void:
	_task_done()


## Ends the background task. False when there was none, or Godot is closing.
func _task_done() -> bool:
	if _task == -1:
		return false
	WorkerThreadPool.wait_for_task_completion(_task)
	_task = -1
	return true


## `ember` takes the project's name and `ember exclude` from the folder it runs
## in, which is the folder Godot runs in.
static func _runs_in_project() -> bool:
	var here := DirAccess.open(".")
	if here == null:
		return false
	var project := ProjectSettings.globalize_path("res://").simplify_path().path_join("")
	return here.get_current_dir().simplify_path().path_join("").begins_with(project)


## Said once per problem: a tracker must never get in the way.
func _complain(what: String) -> void:
	if problem != what:
		problem = what
		push_warning("Ember: " + what)
