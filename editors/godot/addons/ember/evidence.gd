# SPDX-License-Identifier: AGPL-3.0-only
# Copyright (C) Ember contributors. See LICENSE.
@tool
extends RefCounted
## Decides whether a saved file holds a change a person made by hand.
##
## Godot says "this file was saved", never who changed it. So a save counts only
## when the plugin saw a hand change to that file since its last save. When it
## can't tell, the save is not counted.
##
## Everything here stays in memory and is gone when Godot closes. Times are
## passed in, so tests need no waiting.

## A single key adds one character, or two with an auto-closed bracket. More
## than this from one key is a paste, an accepted suggestion or a program.
const MAX_CHARS_PER_KEY := 3
## A hand change older than this when the file is saved says nothing about
## whether you were there for the save.
const STALE_SECS := 120.0
## Saves closer together than this are one edit. Ember's rules only look at the
## time between events, so more would add nothing. The gap is random between
## these, as in the VS Code plugin: someone who saves all the time would
## otherwise look as regular as a script, and Ember holds receipts for that.
const MIN_GAP_SECS := 15.0
const MAX_GAP_SECS := 35.0
## Bigger files are compared whole instead of line by line.
const MAX_LINE_BYTES := 512 * 1024

# File -> time of the last hand change not saved yet.
var _pending := {}
# File -> fingerprints of the versions already seen.
var _seen := {}
var _next_edit := -INF


## Whether a text change came from typing: `keys` keys were pressed right before
## it, `enters` of them Enter. `lines` and `length` are the line count and the
## length of the caret's line, before and after.
static func is_typed(
	keys: int, enters: int, lines: int, length: int, lines_now: int, length_now: int
) -> bool:
	if keys <= 0:
		return false
	if lines_now > lines:
		return lines_now - lines <= enters
	if lines_now < lines:
		return true
	return length_now - length <= MAX_CHARS_PER_KEY * keys


## Text with the same fingerprint has the same lines, ignoring blank lines,
## spaces at the ends and order. The same idea as `ember auto on hand-edits`.
static func fingerprint(text: String) -> String:
	var lines := PackedStringArray()
	for line in text.split("\n"):
		line = line.strip_edges()
		if not line.is_empty():
			lines.append(line)
	lines.sort()
	return "\n".join(lines).sha256_text()


static func file_fingerprint(path: String) -> String:
	if not FileAccess.file_exists(path):
		return ""
	var file := FileAccess.open(path, FileAccess.READ)
	if file == null:
		return ""
	var size := file.get_length()
	file.close()
	if size > MAX_LINE_BYTES or path.get_extension() in ["scn", "res"]:
		return FileAccess.get_sha256(path)
	return fingerprint(FileAccess.get_file_as_string(path))


## You changed `path` in the editor. The version on disk is the one to beat.
func hand_change(path: String, now: float) -> void:
	if not _pending.has(path):
		_is_new_version(path)
	_pending[path] = now


## What you changed in `path` is gone (the file was loaded again from disk).
func discard(path: String) -> void:
	_pending.erase(path)


## `path` was saved. True when that is a hand edit to report.
func saved(path: String, now: float) -> bool:
	var is_new := _is_new_version(path)
	if not _pending.has(path):
		return false
	var changed: float = _pending[path]
	_pending.erase(path)
	if not is_new or now - changed > STALE_SECS or now < _next_edit:
		return false
	_next_edit = now + randf_range(MIN_GAP_SECS, MAX_GAP_SECS)
	return true


## A scene got its first file name.
func rename(from: String, to: String) -> void:
	if _pending.has(from):
		_pending[to] = _pending[from]
		_pending.erase(from)


func _is_new_version(path: String) -> bool:
	var print := file_fingerprint(path)
	var known: Dictionary = _seen.get_or_add(path, {})
	if known.has(print):
		return false
	known[print] = true
	return true
