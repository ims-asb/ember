# SPDX-License-Identifier: AGPL-3.0-only
# Copyright (C) Ember contributors. See LICENSE.
@tool
extends EditorExportPlugin
## Leaves this add-on out of exported games.


func _get_name() -> String:
	return "EmberKeepOut"


func _export_file(path: String, _type: String, _features: PackedStringArray) -> void:
	if path.begins_with("res://addons/ember/"):
		skip()
