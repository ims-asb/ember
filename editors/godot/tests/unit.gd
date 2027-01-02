# SPDX-License-Identifier: AGPL-3.0-only
# Copyright (C) Ember contributors. See LICENSE.
extends SceneTree
## The rules that need no editor. Run by run.py.

const Evidence := preload("res://addons/ember/evidence.gd")
const EmberCli := preload("res://addons/ember/ember_cli.gd")

const FILE := "res://evidence_test.txt"

var failed := 0


func _init() -> void:
	typing()
	fingerprints()
	saves()
	hand_edits_watching()
	finding_ember()
	DirAccess.remove_absolute(ProjectSettings.globalize_path(FILE))
	print("unit: %s" % ("ok" if failed == 0 else "%d failed" % failed))
	quit(mini(failed, 1))


func check(what: String, ok: bool) -> void:
	if not ok:
		failed += 1
		printerr("FAILED: " + what)


func typing() -> void:
	check("one letter", Evidence.is_typed(1, 0, 5, 3, 5, 4))
	check("a bracket that closes itself", Evidence.is_typed(1, 0, 5, 3, 5, 5))
	check("Enter", Evidence.is_typed(1, 1, 5, 8, 6, 1))
	check("deleting lines", Evidence.is_typed(1, 0, 9, 8, 5, 0))
	check("no key, so a program", not Evidence.is_typed(0, 0, 5, 3, 5, 4))
	check("a paste of one long line", not Evidence.is_typed(1, 0, 5, 3, 5, 60))
	check("an accepted suggestion", not Evidence.is_typed(1, 1, 5, 3, 5, 20))
	check("many lines from one key", not Evidence.is_typed(1, 1, 5, 3, 25, 0))


func fingerprints() -> void:
	var a := Evidence.fingerprint("a\n\nb\n")
	check("blank lines, spaces and order", a == Evidence.fingerprint("\tb  \r\na"))
	check("a changed line", a != Evidence.fingerprint("a\nc"))
	check("a repeated line", a != Evidence.fingerprint("a\na\nb"))


func write(text: String) -> void:
	var file := FileAccess.open(FILE, FileAccess.WRITE)
	file.store_string(text)
	file.close()


func saves() -> void:
	var evidence := Evidence.new()
	write("one")
	check("saved with no hand change", not evidence.saved(FILE, 0))
	evidence.hand_change(FILE, 10)
	write("one\ntwo")
	check("a hand change", evidence.saved(FILE, 11))
	check("saved again", not evidence.saved(FILE, 100))
	evidence.hand_change(FILE, 200)
	write("one")
	check("undone: a version seen before", not evidence.saved(FILE, 201))
	evidence.hand_change(FILE, 300)
	write("\n  one\n")
	check("only spaces", not evidence.saved(FILE, 301))
	evidence.hand_change(FILE, 400)
	evidence.discard(FILE)
	write("from disk")
	check("loaded again from disk", not evidence.saved(FILE, 401))
	evidence.hand_change(FILE, 500)
	write("late")
	check("saved long after", not evidence.saved(FILE, 500 + Evidence.STALE_SECS + 1))
	evidence.hand_change(FILE, 1000)
	write("x")
	check("first of two", evidence.saved(FILE, 1000))
	evidence.hand_change(FILE, 1005)
	write("y")
	check("second within seconds", not evidence.saved(FILE, 1005))
	evidence.hand_change(FILE, 1000 + Evidence.MAX_GAP_SECS)
	write("z")
	check("later", evidence.saved(FILE, 1000 + Evidence.MAX_GAP_SECS))
	# An AI tool writes the file, then you save the same text.
	write("written by an AI tool")
	evidence.hand_change(FILE, 2000)
	check("nothing of yours in it", not evidence.saved(FILE, 2001))
	evidence.hand_change("", 3000)
	evidence.rename("", FILE)
	write("a new scene")
	check("a new scene's first save", evidence.saved(FILE, 3001))


func hand_edits_watching() -> void:
	var folder := ProjectSettings.globalize_path("res://watch_test").simplify_path()
	var data := folder.path_join("data")
	var game := folder.path_join("game")
	for dir: String in [
		data.path_join("hand-edits"), game.path_join(".git"), game.path_join("src")
	]:
		DirAccess.make_dir_recursive_absolute(dir)
	var src := game.path_join("src")
	var control := data.path_join("control.json")
	write_json(control, {"hand_told": true})
	# Switched on, but no AI tool was used here: the watcher isn't looking.
	check("no note", not EmberCli.watched(data, src, 10_000))
	write_json(data.path_join("hand-edits/a.json"), {"root": game, "last_ai": 10_000})
	check("an AI tool just used", EmberCli.watched(data, src, 10_000))
	check("half an hour on", not EmberCli.watched(data, src, 10_000 + 30 * 60))
	check("another folder", not EmberCli.watched(data, data, 10_000))
	write_json(control, {"hand_told": true, "hand_edits": false})
	check("switched off", not EmberCli.watched(data, src, 10_000))
	write_json(control, {"hand_told": false, "hand_edits": null})
	check("not told yet", not EmberCli.watched(data, src, 10_000))


func write_json(path: String, what: Dictionary) -> void:
	var file := FileAccess.open(path, FileAccess.WRITE)
	file.store_string(JSON.stringify(what))
	file.close()


func finding_ember() -> void:
	check("ember's own version", EmberCli.is_version("ember 0.1.3\n"))
	check("Ember.js has the same name", not EmberCli.is_version("ember-cli: 6.1.0\nnode: 22.1.0"))
	check("a chosen file that is gone", EmberCli.candidates("/no/such/ember").is_empty())
	var here := ProjectSettings.globalize_path("res://project.godot")
	check("a chosen file", EmberCli.candidates(here) == PackedStringArray([here]))
