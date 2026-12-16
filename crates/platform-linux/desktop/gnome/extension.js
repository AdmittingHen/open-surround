// SPDX-License-Identifier: AGPL-3.0-only
// Open Surround window tracking for GNOME Shell 45+.
// Tells Open Surround which screen each app's windows are on, so an app
// on a side screen can sound from that side. Sends only window positions,
// app ids and screen geometry, over the session bus.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const SERVICE = 'org.bennas.opensurround.Windows';
const PATH = '/org/bennas/opensurround/Windows';
const IFACE = 'org.bennas.opensurround.Windows';
/// Resend everything this often, so a restarted Open Surround catches up.
const HEARTBEAT_S = 5;

export function snapshot(display, layoutManager) {
    const outputs = layoutManager.monitors.map(m => ({
        // Mutter's connector names come from DisplayConfig; Open Surround
        // matches screens by position.
        name: `@${m.index}`,
        x: m.x,
        y: m.y,
        width: m.width,
        height: m.height,
        primary: m.index === layoutManager.primaryIndex,
    }));
    const focus = display.focus_window;
    const windows = display
        .list_all_windows()
        .filter(w => w.get_window_type() === Meta.WindowType.NORMAL && !w.is_skip_taskbar())
        .map(w => ({
            pid: w.get_pid(),
            app: String(w.get_sandboxed_app_id() || w.get_gtk_application_id() || ''),
            class: String(w.get_wm_class() || ''),
            output: `@${w.get_monitor()}`,
            active: w === focus,
        }));
    return JSON.stringify({outputs, windows});
}

export default class OpenSurroundWindows extends Extension {
    enable() {
        this._last = '';
        this._ticks = 0;
        this._handlers = [
            [global.display, global.display.connect('notify::focus-window', () => this._send(false))],
            [global.display, global.display.connect('window-created', () => this._send(false))],
            [Main.layoutManager, Main.layoutManager.connect('monitors-changed', () => this._send(false))],
        ];
        // Windows moving between screens have no single signal; a light
        // poll that only sends on change covers it.
        this._timer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 500, () => {
            this._ticks += 1;
            this._send(this._ticks % (HEARTBEAT_S * 2) === 0);
            return GLib.SOURCE_CONTINUE;
        });
        this._send(true);
    }

    disable() {
        for (const [obj, id] of this._handlers ?? [])
            obj.disconnect(id);
        this._handlers = [];
        if (this._timer) {
            GLib.source_remove(this._timer);
            this._timer = 0;
        }
    }

    _send(force) {
        const s = snapshot(global.display, Main.layoutManager);
        if (!force && s === this._last)
            return;
        this._last = s;
        Gio.DBus.session.call(
            SERVICE, PATH, IFACE, 'Update',
            new GLib.Variant('(s)', [s]),
            null, Gio.DBusCallFlags.NO_AUTO_START, 1000, null,
            (conn, res) => {
                // Open Surround not running: nothing to tell.
                try {
                    conn.call_finish(res);
                } catch {}
            });
    }
}
