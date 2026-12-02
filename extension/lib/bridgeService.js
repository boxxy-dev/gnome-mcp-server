import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {BRIDGE_IFACE_XML} from './dbusXml.js';

function packVariantDict(obj) {
    const out = {};
    for (const [k, v] of Object.entries(obj)) {
        if (v === undefined || v === null)
            continue;
        if (typeof v === 'boolean')
            out[k] = GLib.Variant.new_boolean(v);
        else if (typeof v === 'number' && Number.isInteger(v))
            out[k] = GLib.Variant.new_int64(v);
        else if (typeof v === 'number')
            out[k] = GLib.Variant.new_double(v);
        else if (typeof v === 'string')
            out[k] = GLib.Variant.new_string(v);
    }
    return out;
}

function isWindowMaximized(win) {
    if (typeof win.is_maximized === 'function')
        return Boolean(win.is_maximized());
    return Boolean(win.maximized_horizontally && win.maximized_vertically);
}

function unmaximizeWindow(win) {
    if (typeof win.unmaximize === 'function')
        win.unmaximize();
}

function maximizeWindow(win) {
    if (typeof win.maximize === 'function')
        win.maximize();
}

export class GnomeMcpBridgeService {
    constructor() {
        this._dbusImpl = Gio.DBusExportedObject.wrapJSObject(BRIDGE_IFACE_XML, this);
        this._exported = false;
    }

    export(connection, objectPath) {
        if (!this._exported) {
            this._dbusImpl.export(connection, objectPath);
            this._exported = true;
        }
    }

    unexport() {
        if (this._exported) {
            this._dbusImpl.unexport();
            this._exported = false;
        }
    }

    _findMetaWindow(windowId) {
        const target = Number(windowId);
        for (const actor of global.get_window_actors()) {
            const win = actor.get_meta_window();
            if (win && Number(win.get_id()) === target)
                return {actor, win};
        }
        return null;
    }

    GetShellInfo() {
        const wsManager = global.workspace_manager;
        return packVariantDict({
            overview_visible: Boolean(Main.overview.visible),
            active_workspace: wsManager.get_active_workspace_index(),
            workspace_count: wsManager.get_n_workspaces(),
            monitor_count: global.display.get_n_monitors(),
        });
    }

    ListWindows() {
        const tracker = Shell.WindowTracker.get_default();
        const rows = [];
        for (const actor of global.get_window_actors()) {
            const w = actor.get_meta_window();
            if (!w || w.get_window_type() !== Meta.WindowType.NORMAL)
                continue;
            const rect = w.get_frame_rect();
            const ws = w.get_workspace();
            const app = tracker.get_window_app(w);
            rows.push(packVariantDict({
                id: Number(w.get_id()),
                pid: Number(w.get_pid()),
                title: w.get_title() ?? '',
                wm_class: w.get_wm_class() ?? '',
                gtk_app_id: w.get_gtk_application_id?.() ?? (app ? app.get_id() : ''),
                sandboxed_app_id: w.get_sandboxed_app_id?.() ?? '',
                workspace: ws ? ws.index() : -1,
                monitor: w.get_monitor(),
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
                focused: Boolean(w.has_focus()),
                minimized: Boolean(w.minimized),
                maximized: isWindowMaximized(w),
                fullscreen: Boolean(w.is_fullscreen()),
                above: Boolean(w.is_above()),
                on_all_workspaces: Boolean(w.is_on_all_workspaces()),
                skip_taskbar: Boolean(w.is_skip_taskbar()),
            }));
        }
        return rows;
    }

    ActOnWindow(windowId, action, params) {
        const found = this._findMetaWindow(windowId);
        if (!found) {
            return packVariantDict({
                ok: false,
                status: 'not_found',
            });
        }
        const {win} = found;
        const now = global.get_current_time();
        const unpackInt = (key, fallback) => {
            const v = params[key];
            return v !== undefined ? Number(v.deepUnpack()) : fallback;
        };
        const unpackStr = (key, fallback) => {
            const v = params[key];
            return v !== undefined ? String(v.deepUnpack()) : fallback;
        };

        switch (action) {
        case 'focus':
            if (win.minimized)
                win.unminimize();
            win.get_workspace()?.activate_with_focus(win, now);
            win.activate(now);
            break;
        case 'close':
            win.delete(now);
            break;
        case 'minimize':
            win.minimize();
            break;
        case 'unminimize':
            win.unminimize();
            break;
        case 'maximize':
            maximizeWindow(win);
            break;
        case 'unmaximize':
            unmaximizeWindow(win);
            break;
        case 'fullscreen':
            win.make_fullscreen();
            break;
        case 'unfullscreen':
            win.unmake_fullscreen();
            break;
        case 'pin':
            win.make_above();
            break;
        case 'unpin':
            win.unmake_above();
            break;
        case 'stick':
            win.stick();
            break;
        case 'unstick':
            win.unstick();
            break;
        case 'move_resize': {
            const cur = win.get_frame_rect();
            const x = unpackInt('x', cur.x);
            const y = unpackInt('y', cur.y);
            const width = Math.max(64, unpackInt('width', cur.width));
            const height = Math.max(64, unpackInt('height', cur.height));
            unmaximizeWindow(win);
            win.move_resize_frame(true, x, y, width, height);
            break;
        }
        case 'snap': {
            const pos = unpackStr('position', 'left');
            const monitor = unpackInt('monitor', win.get_monitor());
            const ws = win.get_workspace() ?? global.workspace_manager.get_active_workspace();
            const work = ws.get_work_area_for_monitor(monitor);
            unmaximizeWindow(win);
            const halfW = Math.floor(work.width / 2);
            const halfH = Math.floor(work.height / 2);
            const layouts = {
                left: [work.x, work.y, halfW, work.height],
                right: [work.x + halfW, work.y, work.width - halfW, work.height],
                top: [work.x, work.y, work.width, halfH],
                bottom: [work.x, work.y + halfH, work.width, work.height - halfH],
                top_left: [work.x, work.y, halfW, halfH],
                top_right: [work.x + halfW, work.y, work.width - halfW, halfH],
                bottom_left: [work.x, work.y + halfH, halfW, work.height - halfH],
                bottom_right: [work.x + halfW, work.y + halfH, work.width - halfW, work.height - halfH],
                center: [
                    work.x + Math.floor(work.width * 0.125),
                    work.y + Math.floor(work.height * 0.125),
                    Math.floor(work.width * 0.75),
                    Math.floor(work.height * 0.75),
                ],
            };
            const targetRect = layouts[pos];
            if (!targetRect) {
                return packVariantDict({ok: false, status: `invalid_snap_position:${pos}`});
            }
            win.move_resize_frame(true, targetRect[0], targetRect[1], targetRect[2], targetRect[3]);
            break;
        }
        case 'move_to_workspace': {
            const idx = unpackInt('workspace', 0);
            const follow = Boolean(params.follow?.deepUnpack?.() ?? false);
            const ws = global.workspace_manager.get_workspace_by_index(idx);
            if (!ws)
                return packVariantDict({ok: false, status: 'workspace_not_found'});
            win.change_workspace(ws);
            if (follow)
                ws.activate_with_focus(win, now);
            break;
        }
        case 'move_to_monitor': {
            const mon = unpackInt('monitor', 0);
            win.move_to_monitor(mon);
            break;
        }
        default:
            return packVariantDict({ok: false, status: `unknown_action:${action}`});
        }

        const rect = win.get_frame_rect();
        return packVariantDict({
            ok: true,
            status: 'applied',
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
        });
    }

    ListWorkspaces() {
        const wsManager = global.workspace_manager;
        const activeIdx = wsManager.get_active_workspace_index();
        const count = wsManager.get_n_workspaces();
        const out = [];
        for (let i = 0; i < count; i++) {
            const ws = wsManager.get_workspace_by_index(i);
            const windows = ws.list_windows().filter(
                w => w.get_window_type() === Meta.WindowType.NORMAL && !w.is_skip_taskbar()
            );
            out.push(packVariantDict({
                index: i,
                active: i === activeIdx,
                window_count: windows.length,
            }));
        }
        return out;
    }

    SwitchWorkspace(index) {
        const ws = global.workspace_manager.get_workspace_by_index(index);
        if (!ws)
            return false;
        ws.activate(global.get_current_time());
        return true;
    }

    CaptureScreenPngAsync(params, invocation) {
        const [includeCursor] = params;
        try {
            const screenshot = new Shell.Screenshot();
            const stream = Gio.MemoryOutputStream.new_resizable();
            screenshot.screenshot(
                Boolean(includeCursor),
                stream,
                (_src, res) => {
                    try {
                        screenshot.screenshot_finish(res);
                        stream.close(null);
                        const bytes = stream.steal_as_bytes();
                        invocation.return_value(new GLib.Variant('(ay)', [bytes.toArray()]));
                    } catch (err) {
                        invocation.return_dbus_error(
                            'dev.boxxy.GnomeMcp.Bridge1.Error.CaptureFailed',
                            String(err)
                        );
                    }
                }
            );
        } catch (err) {
            invocation.return_dbus_error(
                'dev.boxxy.GnomeMcp.Bridge1.Error.CaptureFailed',
                String(err)
            );
        }
    }

    CaptureWindowPngAsync(params, invocation) {
        const [windowId, includeFrame] = params;
        const found = this._findMetaWindow(windowId);
        if (!found) {
            invocation.return_dbus_error(
                'dev.boxxy.GnomeMcp.Bridge1.Error.NotFound',
                `Window ${windowId} not found`
            );
            return;
        }

        const {win} = found;
        const now = global.get_current_time();
        if (win.minimized)
            win.unminimize();
        win.activate(now);

        try {
            const screenshot = new Shell.Screenshot();
            const stream = Gio.MemoryOutputStream.new_resizable();
            screenshot.screenshot_window(
                Boolean(includeFrame),
                false,
                stream,
                (_src, res) => {
                    try {
                        screenshot.screenshot_window_finish(res);
                        stream.close(null);
                        const bytes = stream.steal_as_bytes();
                        invocation.return_value(new GLib.Variant('(ay)', [bytes.toArray()]));
                    } catch (err) {
                        invocation.return_dbus_error(
                            'dev.boxxy.GnomeMcp.Bridge1.Error.CaptureFailed',
                            String(err)
                        );
                    }
                }
            );
        } catch (err) {
            invocation.return_dbus_error(
                'dev.boxxy.GnomeMcp.Bridge1.Error.CaptureFailed',
                String(err)
            );
        }
    }

    ToggleOverview(target) {
        if (target === 'hide') {
            Main.overview.hide();
        } else if (target === 'app_grid') {
            Main.overview.showApps();
        } else if (target === 'show') {
            Main.overview.show();
        } else {
            Main.overview.toggle();
        }
        return Boolean(Main.overview.visible);
    }

    ReadClipboardAsync(_params, invocation) {
        const clipboard = St.Clipboard.get_default();
        clipboard.get_text(St.ClipboardType.CLIPBOARD, (_clip, text) => {
            invocation.return_value(new GLib.Variant('(s)', [text ?? '']));
        });
    }

    WriteClipboard(text) {
        const clipboard = St.Clipboard.get_default();
        clipboard.set_text(St.ClipboardType.CLIPBOARD, String(text));
        return true;
    }
}
