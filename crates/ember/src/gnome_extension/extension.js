// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// GNOME on Wayland doesn't tell programs which app is in front. This tells
// Ember that one thing: the app's class. No window title, nothing else.
//
// For timelapses it also pictures the window in front, if it is one of the art,
// 3D and PCB apps below. Any program can ask this, not just Ember, so the list is
// kept here and not taken from who asks.

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const INTERFACE = `
<node>
  <interface name="dev.ember.Front">
    <method name="Get">
      <arg type="s" direction="out" name="wm_class"/>
    </method>
    <method name="CanPicture">
      <arg type="b" direction="out" name="yes"/>
    </method>
    <method name="Picture">
      <arg type="s" direction="out" name="wm_class"/>
      <arg type="ay" direction="out" name="png"/>
    </method>
  </interface>
</node>`;

const APPS = new Set([/* apps */]);

function listed(wmClass) {
    const name = wmClass.toLowerCase();
    return APPS.has(name) || APPS.has(name.replace(/[-\s]*[\d.]+$/, ''));
}

function picture() {
    return new Promise((resolve, reject) => {
        const stream = Gio.MemoryOutputStream.new_resizable();
        // No title bar, no mouse pointer.
        new Shell.Screenshot().screenshot_window(false, false, stream, (shot, result) => {
            try {
                shot.screenshot_window_finish(result);
                stream.close(null);
                resolve(stream.steal_as_bytes().toArray());
            } catch (e) {
                reject(e);
            }
        });
    });
}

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

    CanPicture() {
        return true;
    }

    // No picture is an empty one.
    async PictureAsync(_args, invocation) {
        const wmClass = this.Get();
        const answer = png => invocation.return_value(new GLib.Variant('(say)', [wmClass, png]));
        try {
            answer(listed(wmClass) ? await picture() : []);
        } catch {
            answer([]);
        }
    }
}
