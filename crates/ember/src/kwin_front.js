// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// Loaded into KWin while Ember is watching: says which app's window is active.
// Only its class, never its title.
function send(window) {
    callDBus("dev.ember.Desk", "/dev/ember/Desk", "dev.ember.Desk", "Front",
        window ? String(window.resourceClass) : "");
}
var changed = workspace.windowActivated || workspace.clientActivated;
changed.connect(send);
send(workspace.activeWindow || workspace.activeClient);
