// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// GNOME on Wayland doesn't tell programs which app is in front. This tells
// Ember that one thing: the app's class. No window title, nothing else.

import Gio from 'gi://Gio';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const INTERFACE = `
<node>
  <interface name="dev.ember.Front">
    <method name="Get">
      <arg type="s" direction="out" name="wm_class"/>
    </method>
  </interface>
</node>`;

export default class EmberFront extends Extension {
    enable() {
        this._dbus = Gio.DBusExportedObject.wrapJSObject(INTERFACE, this);
        this._dbus.export(Gio.DBus.session, '/dev/ember/Front');
    }

    disable() {
        this._dbus.unexport();
        this._dbus = null;
    }

    Get() {
        return global.display.focus_window?.get_wm_class() ?? '';
    }
}
