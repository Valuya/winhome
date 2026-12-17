/* WinHome bridge — exposes window/monitor info and a "move window to monitor"
 * call over D-Bus, because Wayland clients cannot do any of this themselves.
 *
 * Object is exported on gnome-shell's own bus connection, so callers use:
 *   destination org.gnome.Shell, path /be/valuya/WinHome, iface be.valuya.WinHome
 */

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const OBJECT_PATH = '/be/valuya/WinHome';

/* Bumped whenever the D-Bus interface grows, so the CLI can tell an old
 * bridge (still loaded until the next login) from a current one. */
const BRIDGE_VERSION = 2;

const IFACE = `
<node>
  <interface name="be.valuya.WinHome">
    <method name="ListWindows">
      <arg type="s" direction="out" name="json"/>
    </method>
    <method name="ListMonitors">
      <arg type="s" direction="out" name="json"/>
    </method>
    <method name="BridgeVersion">
      <arg type="u" direction="out" name="version"/>
    </method>
    <method name="MoveWindow">
      <arg type="s" direction="in" name="id"/>
      <arg type="i" direction="in" name="monitor"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="PlaceWindow">
      <arg type="s" direction="in" name="id"/>
      <arg type="i" direction="in" name="monitor"/>
      <arg type="d" direction="in" name="x"/>
      <arg type="d" direction="in" name="y"/>
      <arg type="d" direction="in" name="width"/>
      <arg type="d" direction="in" name="height"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="ActivateWindow">
      <arg type="s" direction="in" name="id"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
    <signal name="WindowChanged">
      <arg type="s" name="id"/>
      <arg type="i" name="monitor"/>
      <arg type="s" name="reason"/>
    </signal>
    <signal name="MonitorsChanged"/>
  </interface>
</node>`;

/* A monitor reshuffle moves windows around on its own; anything we observe
 * during this window is the compositor's doing, not the user's. */
const LAYOUT_SETTLE_MS = 6000;
const MOVE_DEBOUNCE_MS = 350;
/* Time for a client to answer a resize before we check what it accepted. */
const SETTLE_MS = 250;

function now() {
    return GLib.get_monotonic_time() / 1000;
}

export default class WinHomeExtension extends Extension {
    enable() {
        this._tracked = new Map();       // window id -> {win, monitor, handlerIds, timeoutId}
        this._displayIds = [];
        this._layoutIds = [];
        this._layoutSettleUntil = 0;

        this._dbus = Gio.DBusExportedObject.wrapJSObject(IFACE, this);
        this._dbus.export(Gio.DBus.session, OBJECT_PATH);

        const display = global.display;
        this._displayIds.push(display.connect('window-created',
            (_d, win) => this._onWindowCreated(win)));
        this._displayIds.push(display.connect('window-entered-monitor',
            (_d, monitor, win) => this._onEnteredMonitor(win, monitor)));
        this._displayIds.push(display.connect('grab-op-end',
            (...args) => this._onGrabEnd(args)));

        this._layoutIds.push(Main.layoutManager.connect('monitors-changed',
            () => this._onMonitorsChanged()));

        for (const win of this._allWindows())
            this._track(win);
    }

    disable() {
        for (const id of this._displayIds)
            global.display.disconnect(id);
        this._displayIds = [];

        for (const id of this._layoutIds)
            Main.layoutManager.disconnect(id);
        this._layoutIds = [];

        for (const [, entry] of this._tracked)
            this._untrackEntry(entry);
        this._tracked.clear();

        this._dbus?.unexport();
        this._dbus = null;
    }

    /* ---------------------------------------------------------------- D-Bus */

    ListWindows() {
        const windows = [];
        for (const w of this._allWindows()) {
            try {
                if (!w || w.get_window_type() === Meta.WindowType.DESKTOP)
                    continue;
                windows.push(this._describeWindow(w));
            } catch (e) {
                logError(e, 'winhome: skipping a window');
            }
        }
        return JSON.stringify(windows);
    }

    ListMonitors() {
        return JSON.stringify(this._describeMonitors());
    }

    MoveWindow(id, monitor) {
        const win = this._allWindows().find(w => String(w.get_id()) === id);
        if (!win)
            return false;
        if (monitor < 0 || monitor >= Main.layoutManager.monitors.length)
            return false;
        if (win.get_monitor() === monitor)
            return true;

        const wasMaximized = this._maximizeFlags(win);

        win.move_to_monitor(monitor);

        // Mutter usually carries the maximized state across; repair it if not.
        if (wasMaximized && !win.is_fullscreen()) {
            GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {
                if (this._maximizeFlags(win) !== wasMaximized)
                    this._maximize(win, wasMaximized);
                return GLib.SOURCE_REMOVE;
            });
        }

        const entry = this._tracked.get(id);
        if (entry)
            entry.monitor = monitor;
        return true;
    }

    BridgeVersion() {
        return BRIDGE_VERSION;
    }

    /* Put a window on a monitor at a rectangle given as fractions of that
     * monitor's work area (panel and dock excluded). A full rectangle means
     * "maximize". The caller decides the rectangle; this only applies it. */
    PlaceWindow(id, monitor, x, y, width, height) {
        const win = this._findWindow(id);
        if (!win || win.is_fullscreen())
            return false;
        if (monitor < 0 || monitor >= Main.layoutManager.monitors.length)
            return false;
        if (![x, y, width, height].every(Number.isFinite) ||
            width <= 0 || height <= 0 || x < 0 || y < 0 ||
            x + width > 1.0001 || y + height > 1.0001)
            return false;

        if (win.minimized)
            win.unminimize();

        const full = x <= 0.0001 && y <= 0.0001 && width >= 0.9999 && height >= 0.9999;
        if (full) {
            if (win.get_monitor() !== monitor)
                win.move_to_monitor(monitor);
            this._maximize(win, Meta.MaximizeFlags.BOTH);
            this._remember(id, monitor);
            return true;
        }

        if (this._maximizeFlags(win))
            this._unmaximize(win);
        // Mutter keeps a plain move_resize on the window's current monitor;
        // hand it over to the target monitor first.
        if (win.get_monitor() !== monitor)
            win.move_to_monitor(monitor);

        const area = win.get_work_area_for_monitor(monitor);
        const rect = {
            x: Math.round(area.x + x * area.width),
            y: Math.round(area.y + y * area.height),
            width: Math.round(width * area.width),
            height: Math.round(height * area.height),
        };
        // Unmaximizing animates the old size back; apply ours once that is done.
        GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {
            try {
                if (this._findWindow(id) === win)
                    win.move_resize_frame(true, rect.x, rect.y, rect.width, rect.height);
            } catch (e) {
                logError(e, 'winhome: placing a window');
            }
            return GLib.SOURCE_REMOVE;
        });
        // Apps with a minimum size refuse part of the resize, and Mutter then
        // drops the position too. Once the size has settled, line the window
        // up against the edges the rectangle touches, at whatever size it took.
        GLib.timeout_add(GLib.PRIORITY_DEFAULT, SETTLE_MS, () => {
            try {
                if (this._findWindow(id) === win)
                    this._alignTo(win, area, rect);
            } catch (e) {
                logError(e, 'winhome: aligning a window');
            }
            return GLib.SOURCE_REMOVE;
        });
        this._remember(id, monitor);
        return true;
    }

    ActivateWindow(id) {
        const win = this._findWindow(id);
        if (!win)
            return false;
        Main.activateWindow(win);
        return true;
    }

    /* --------------------------------------------------------------- helpers */

    _findWindow(id) {
        return this._allWindows().find(w => String(w.get_id()) === id) ?? null;
    }

    _alignTo(win, area, rect) {
        const actual = win.get_frame_rect();
        const EDGE = 2;
        const touchesRight = rect.x + rect.width >= area.x + area.width - EDGE;
        const touchesBottom = rect.y + rect.height >= area.y + area.height - EDGE;
        const touchesLeft = rect.x <= area.x + EDGE;
        const touchesTop = rect.y <= area.y + EDGE;

        let x = touchesRight && !touchesLeft ? rect.x + rect.width - actual.width : rect.x;
        let y = touchesBottom && !touchesTop ? rect.y + rect.height - actual.height : rect.y;
        x = Math.max(area.x, Math.min(x, area.x + area.width - actual.width));
        y = Math.max(area.y, Math.min(y, area.y + area.height - actual.height));
        if (x !== actual.x || y !== actual.y)
            win.move_frame(true, x, y);
    }

    _remember(id, monitor) {
        const entry = this._tracked.get(id);
        if (entry)
            entry.monitor = monitor;
    }

    _unmaximize(w) {
        if (typeof w.set_unmaximize_flags === 'function') {
            w.set_unmaximize_flags(Meta.MaximizeFlags.BOTH);
            w.unmaximize();
        } else {
            w.unmaximize(Meta.MaximizeFlags.BOTH);
        }
    }

    /* Mutter 18 replaced get_maximized()/maximize(flags) with
     * is_maximized()/set_maximize_flags(); support both. */
    _maximizeFlags(w) {
        if (typeof w.get_maximize_flags === 'function')
            return w.is_maximized() ? w.get_maximize_flags() : 0;
        if (typeof w.get_maximized === 'function')
            return w.get_maximized();
        return 0;
    }

    _maximize(w, flags) {
        if (typeof w.set_maximize_flags === 'function') {
            w.set_maximize_flags(flags || Meta.MaximizeFlags.BOTH);
            w.maximize();
        } else {
            w.maximize(flags || Meta.MaximizeFlags.BOTH);
        }
    }

    _allWindows() {
        if (typeof global.display.list_all_windows === 'function')
            return global.display.list_all_windows();
        return global.get_window_actors().map(a => a.meta_window);
    }

    _describeWindow(w) {
        const app = Shell.WindowTracker.get_default().get_window_app(w);
        const rect = w.get_frame_rect();
        const workspace = w.get_workspace();
        return {
            id: String(w.get_id()),
            title: w.get_title() ?? '',
            wm_class: w.get_wm_class() ?? '',
            wm_class_instance: w.get_wm_class_instance() ?? '',
            app_id: app ? app.get_id() : (w.get_gtk_application_id() ?? ''),
            app_name: app ? app.get_name() : '',
            pid: w.get_pid(),
            monitor: w.get_monitor(),
            workspace: workspace ? workspace.index() : -1,
            on_all_workspaces: w.is_on_all_workspaces(),
            normal: w.get_window_type() === Meta.WindowType.NORMAL,
            skip_taskbar: w.is_skip_taskbar(),
            maximized: this._maximizeFlags(w) !== 0,
            fullscreen: w.is_fullscreen(),
            minimized: w.minimized,
            focused: w.has_focus(),
            user_time: w.get_user_time(),
            x: rect.x, y: rect.y, width: rect.width, height: rect.height,
        };
    }

    _describeMonitors() {
        const primary = Main.layoutManager.primaryIndex;
        return Main.layoutManager.monitors.map((m, i) => {
            const index = m.index ?? i;
            const area = Main.layoutManager.getWorkAreaForMonitor(index);
            return {
                index,
                x: m.x, y: m.y, width: m.width, height: m.height,
                work_area: area
                    ? {x: area.x, y: area.y, width: area.width, height: area.height}
                    : null,
                scale: m.geometry_scale ?? 1,
                primary: index === primary,
                connector: this._connectorFor(index),
            };
        });
    }

    _connectorFor(index) {
        // Not exposed by every shell version; winhome falls back to matching
        // the monitor geometry against Mutter's DisplayConfig.
        try {
            const mm = global.backend.get_monitor_manager();
            if (typeof mm.get_monitor_connector === 'function')
                return mm.get_monitor_connector(index);
        } catch { /* ignore */ }
        return null;
    }

    /* --------------------------------------------------------------- signals */

    _track(win) {
        if (!win || win.get_window_type() === Meta.WindowType.DESKTOP)
            return;
        const id = String(win.get_id());
        if (this._tracked.has(id))
            return;
        const entry = {win, monitor: win.get_monitor(), handlerIds: [], timeoutId: 0};
        entry.handlerIds.push(win.connect('unmanaged', () => {
            this._untrackEntry(entry);
            this._tracked.delete(id);
        }));
        this._tracked.set(id, entry);
    }

    _untrackEntry(entry) {
        if (entry.timeoutId) {
            GLib.source_remove(entry.timeoutId);
            entry.timeoutId = 0;
        }
        for (const id of entry.handlerIds) {
            try {
                entry.win.disconnect(id);
            } catch { /* already gone */ }
        }
        entry.handlerIds = [];
    }

    _onWindowCreated(win) {
        this._track(win);
        const id = String(win.get_id());
        // Let the app settle so its title and class are actually set.
        GLib.timeout_add(GLib.PRIORITY_DEFAULT, 400, () => {
            if (this._tracked.has(id))
                this._emitWindowChanged(id, win.get_monitor(), 'new');
            return GLib.SOURCE_REMOVE;
        });
    }

    _onEnteredMonitor(win, monitor) {
        if (!win)
            return;
        this._track(win);
        const id = String(win.get_id());
        const entry = this._tracked.get(id);
        if (!entry)
            return;
        if (entry.timeoutId)
            GLib.source_remove(entry.timeoutId);
        entry.timeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, MOVE_DEBOUNCE_MS, () => {
            entry.timeoutId = 0;
            const current = entry.win.get_monitor();
            if (current !== entry.monitor && current >= 0) {
                entry.monitor = current;
                const reason = now() < this._layoutSettleUntil ? 'layout' : 'user';
                this._emitWindowChanged(id, current, reason);
            }
            return GLib.SOURCE_REMOVE;
        });
        void monitor;
    }

    _onGrabEnd(args) {
        const win = args.find(a => a instanceof Meta.Window);
        if (!win)
            return;
        const id = String(win.get_id());
        const entry = this._tracked.get(id);
        const current = win.get_monitor();
        if (!entry || current < 0 || entry.monitor === current)
            return;
        entry.monitor = current;
        this._emitWindowChanged(id, current, 'user');
    }

    _onMonitorsChanged() {
        this._layoutSettleUntil = now() + LAYOUT_SETTLE_MS;
        for (const [, entry] of this._tracked)
            entry.monitor = entry.win.get_monitor();
        this._dbus?.emit_signal('MonitorsChanged', null);
    }

    _emitWindowChanged(id, monitor, reason) {
        this._dbus?.emit_signal('WindowChanged',
            new GLib.Variant('(sis)', [id, monitor, reason]));
    }
}
