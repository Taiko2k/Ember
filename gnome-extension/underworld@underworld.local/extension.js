// Underworld Bridge: GNOME Shell side of the Underworld VR dashboard.
//
// Owns one high-resolution virtual monitor (the "dashboard monitor") throughout the
// VR session, moves the windows the user picks onto it, tiles them,
// reports where they are, injects VR pointer/keyboard input, and puts every
// window back when the session closes. Hiding the overlay keeps the tiles live.
//
// D-Bus: name org.underworld.Bridge, object /org/underworld/Bridge, interface org.underworld.Bridge1.
//
// Access: a client must call Hello first. The first time a program asks, GNOME Shell shows
// a dialog; when the user allows it, the client gets a token to present next time. Only
// the client that opened the dashboard may drive it, and input only reaches the dashboard
// monitor. This keeps other programs, and sandboxed apps that can see the session bus,
// from using the bridge. It cannot stop a program running unsandboxed as the same user.

import Clutter from 'gi://Clutter';
import Cogl from 'gi://Cogl';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import IBus from 'gi://IBus';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';

import {Extension, InjectionManager} from 'resource:///org/gnome/shell/extensions/extension.js';
import {getIBusManager} from 'resource:///org/gnome/shell/misc/ibusManager.js';
import * as AppFavorites from 'resource:///org/gnome/shell/ui/appFavorites.js';
import * as Dialog from 'resource:///org/gnome/shell/ui/dialog.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as ModalDialog from 'resource:///org/gnome/shell/ui/modalDialog.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

import {CELL, desktopRestoreRect, dropInRow, fitsDesktopSize, fitsMonitor, freeCell, fromCell, monitorSize} from './windowLayout.js';
import {WindowStreams} from './windowStreams.js';
import {dashboardScales, parseState, planLayout, planRestore, snapshotLayout} from './displayLayout.js';

Gio._promisify(Gio.DBusConnection.prototype, 'call');

const BUS_NAME = 'org.underworld.Bridge';
const OBJECT_PATH = '/org/underworld/Bridge';
const IFACE_NAME = 'org.underworld.Bridge1';

const IFACE_XML = `
<node>
  <interface name="${IFACE_NAME}">
    <method name="Hello">
      <arg type="s" direction="in" name="saved_token"/>
      <arg type="s" direction="out" name="token"/>
    </method>
    <method name="OpenDashboard">
      <arg type="i" direction="in" name="width_px"/>
      <arg type="i" direction="in" name="height_px"/>
      <arg type="d" direction="in" name="scale"/>
      <arg type="u" direction="out" name="pipewire_node_id"/>
    </method>
    <method name="CloseDashboard"/>
    <method name="CloseDashboardForExit"/>
    <method name="SetDashboardVisible">
      <arg type="b" direction="in" name="visible"/>
    </method>
    <method name="SetDashboardScale">
      <arg type="d" direction="in" name="scale"/>
    </method>
    <method name="ListItems">
      <arg type="s" direction="out" name="items_json"/>
    </method>
    <method name="ActivateItem">
      <arg type="s" direction="in" name="item_id"/>
    </method>
    <method name="ActivateItemTraced">
      <arg type="s" direction="in" name="item_id"/>
      <arg type="t" direction="in" name="job"/>
    </method>
    <method name="HideAll"/>
    <method name="HideWindow">
      <arg type="s" direction="in" name="id"/>
    </method>
    <method name="CloseWindow">
      <arg type="s" direction="in" name="id"/>
    </method>
    <method name="LockWindow">
      <arg type="s" direction="in" name="id"/>
      <arg type="i" direction="in" name="slot"/>
    </method>
    <method name="SetPin">
      <arg type="s" direction="in" name="id"/>
      <arg type="s" direction="in" name="mode"/>
    </method>
    <method name="ResizeWindow">
      <arg type="s" direction="in" name="id"/>
      <arg type="i" direction="in" name="width"/>
      <arg type="i" direction="in" name="height"/>
    </method>
    <method name="GetLayout">
      <arg type="s" direction="out" name="layout_json"/>
    </method>
    <method name="PointerMotion">
      <arg type="d" direction="in" name="x"/>
      <arg type="d" direction="in" name="y"/>
    </method>
    <method name="PointerButton">
      <arg type="u" direction="in" name="button"/>
      <arg type="b" direction="in" name="pressed"/>
    </method>
    <method name="DragSurface">
      <arg type="b" direction="in" name="under_pointer"/>
      <arg type="b" direction="out" name="done"/>
    </method>
    <method name="PointerScroll">
      <arg type="d" direction="in" name="dx"/>
      <arg type="d" direction="in" name="dy"/>
    </method>
    <method name="Key">
      <arg type="u" direction="in" name="keyval"/>
      <arg type="b" direction="in" name="pressed"/>
    </method>
    <method name="KeyCode">
      <arg type="u" direction="in" name="evdev_keycode"/>
      <arg type="b" direction="in" name="pressed"/>
    </method>
    <method name="FocusWindow">
      <arg type="s" direction="in" name="id"/>
    </method>
    <method name="TypeText">
      <arg type="s" direction="in" name="text"/>
    </method>
    <method name="PressEnter"/>
    <signal name="ItemsChanged"/>
    <signal name="LayoutChanged">
      <arg type="s" name="layout_json"/>
    </signal>
    <signal name="TextFocus">
      <arg type="b" name="focused"/>
      <arg type="s" name="window_id"/>
      <arg type="u" name="purpose"/>
    </signal>
  </interface>
</node>`;

const TEXT_FOCUS_SAMPLE_MS = 50;
const TEXT_FOCUS_DEBOUNCE_US = 150_000;
const IBUS_PURPOSE = [
    'NORMAL', 'ALPHA', 'DIGITS', 'NUMBER', 'PHONE', 'URL', 'EMAIL', 'NAME',
    'PASSWORD', 'PASSWORD', 'TERMINAL', 'DATE', 'TIME', 'DATETIME',
].map(name => Clutter.InputContentPurpose[name]);
const TILE_GAP = 16; // logical px between tiles and around the edge
const CONFIG_DIR = GLib.build_filenamev([GLib.get_user_config_dir(), 'underworld']);
// [{exe, token_sha256, approved}]: programs the user allowed, and a hash of the token each holds.
const APPROVALS_PATH = GLib.build_filenamev([CONFIG_DIR, 'approved-callers.json']);
// Written by tools/headless-shell.sh into its private config. Honoured only in a headless
// shell, so the automated tests run without a dialog nobody can click.
const TEST_TRUST_PATH = GLib.build_filenamev([CONFIG_DIR, 'trust-all-callers-in-headless-test-shell']);
const CONSENT_TIMEOUT_S = 120;
// What OpenDashboard accepts (physical px of the virtual monitor, and its GNOME scale).
const DASH_MIN_PX = 640;
const DASH_MAX_PX = 8192;
const DASH_MIN_SCALE = 1;
const DASH_MAX_SCALE = 4;
const ERR = 'org.underworld.Bridge1.Error';
const DISPLAY_CONFIG = 'org.gnome.Mutter.DisplayConfig';
const DISPLAY_CONFIG_PATH = '/org/gnome/Mutter/DisplayConfig';
const APPLY_TEMPORARY = 1; // ApplyMonitorsConfig method: not saved to monitors.xml
// After the dashboard closes: wait this often, this many times, for its monitor to go.
const LAYOUT_RESTORE_POLL_MS = 300;
const LAYOUT_RESTORE_TRIES = 10;
// TypeText: longest text accepted, and the pause between characters.
const TYPE_MAX_CHARS = 4000;
const TYPE_PENDING_MAX = 4100; // typed-but-not-sent keys allowed in the queue at once
const TYPE_INTERVAL_MS = 4;
const RESTORE_SETTLE_MS = 150;
// Tiles: requests to reach the tile rect are repeated at these delays after a retile, since
// unmaximize, monitor moves and slow clients don't always take the first one.
const SETTLE_RETRY_MS = [150, 400, 900, 1600];
// Hold the slot while waiting for the requested size. After this deadline
// a client that enforces its own size may use a clipped, unobstructed crop.
const FRESH_HIDE_MS = 350;
// A window VR still can't show after this long is placed again, up to STUCK_ATTEMPTS times.
const STUCK_MS = 2000;
const STUCK_ATTEMPTS = 3;
// X11 clients take a new display scale at their own pace: check their windows at these times.
const X11_KEEP_MS = [250, 700, 1500, 3000];
// The desk mouse has the pointer again once it moves this long after the last VR motion.
const VR_POINTER_MS = 150;
// Input this long (ms) after the last of VR's own came from the desk's mouse or keyboard.
const DESK_INPUT_MS = 300;
// A window that appears this soon (s) after a click or key press in VR was opened by it.
const VR_LAUNCH_S = 30;
// Windows that close as soon as the user does something else, and are always on top.
const MENU_TYPES = new Set([Meta.WindowType.DROPDOWN_MENU, Meta.WindowType.POPUP_MENU, Meta.WindowType.TOOLTIP,
    Meta.WindowType.NOTIFICATION, Meta.WindowType.COMBO, Meta.WindowType.DND, Meta.WindowType.OVERRIDE_OTHER]);
const TILE_SIZE_TOLERANCE = 8; // logical pixels, including client resize increments
// A tile that changes size on its own (a client applying its saved size late) is put back,
// at most this many times per window within CORRECTION_WINDOW_MS, so we never fight a client.
const CORRECTION_BUDGET = 4;
const CORRECTION_WINDOW_MS = 3000;

function log(msg) {
    console.log(`[underworld] ${msg}`);
}

function activationStage(job, stage) {
    if (job)
        log(`[activation] job=${job} stage=${stage} +${((GLib.get_monotonic_time() - job) / 1000).toFixed(1)}ms`);
}

function bridgeError(name, message) {
    const e = new Error(message);
    e.dbusError = name;
    return e;
}

const denied = msg => bridgeError(`${ERR}.AccessDenied`, msg);

function sha256(text) {
    return GLib.compute_checksum_for_string(GLib.ChecksumType.SHA256, text, -1);
}

function randomToken() {
    const stream = Gio.File.new_for_path('/dev/urandom').read(null);
    try {
        const bytes = stream.read_bytes(32, null).toArray();
        if (bytes.length !== 32)
            throw new Error('short read from /dev/urandom');
        return Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('');
    } finally {
        stream.close(null);
    }
}

function windowId(w) {
    return String(w.get_id());
}

function isEligible(w) {
    // Native Wayland and XWayland windows are both eligible. XWayland apps work but are
    // rendered at 1x and upscaled, so they look softer than native Wayland apps.
    if (!w)
        return false;
    if (w.get_window_type() !== Meta.WindowType.NORMAL || isDragSurface(w))
        return false;
    if (w.is_skip_taskbar() || w.get_transient_for())
        return false;
    return true;
}

// The host's own transparent window (crates/underworld-dnd) that takes drops and starts drags for VR.
// It is no app window: it is never listed, tiled or shown as a panel.
const DRAG_SURFACE = 'org.underworld.DragSurface';
const isDragSurface = w => w.get_wm_class() === DRAG_SURFACE;

function allWindows() {
    return global.get_window_actors().map(a => a.meta_window).filter(w => w && !isDragSurface(w));
}

function rectOf(w) {
    const r = w.get_frame_rect();
    return {x: r.x, y: r.y, width: r.width, height: r.height};
}

// Emission hooks run before Shell's existing Shell.WM signal handlers. Arm its
// one-shot skip only for an effect Mutter actually emits for this window.
function skipEffect(signal, matches) {
    const wm = global.window_manager;
    const id = GObject.signal_lookup(signal, Shell.WM.$gtype);
    const hook = GObject.signal_add_emission_hook(id, 0, (_hint, [emitter, actor]) => {
        const w = actor?.meta_window;
        if (emitter === wm && w && matches(w)) {
            Main.wm.skipNextEffect(actor);
            log(`skipped ${signal} effect for ${windowId(w)}`);
        }
        return true;
    });
    return () => GObject.signal_remove_emission_hook(id, hook);
}

function withoutWindowEffect(w, change) {
    const actor = w.get_compositor_private();
    if (!actor) {
        change();
        return;
    }
    const wm = Main.wm;
    // Private Shell field: if a Shell version lacks it, only skip (never clear).
    const skipped = wm._skippedActors;
    const alreadySkipped = skipped?.has?.(actor) ?? true;
    wm.skipNextEffect(actor);
    try {
        change();
    } finally {
        // GNOME Shell 49–51 has no cancellation API. A plain move or resize may
        // emit no effect, so clear our unused skip before it affects a later action.
        if (!alreadySkipped)
            skipped.delete(actor);
    }
}

function skipVisibilityEffect(w, signal) {
    const stop = skipEffect(signal, win => win === w);
    // Mutter processes queued visibility in CALC_SHOWING, ahead of BEFORE_REDRAW.
    global.compositor.get_laters().add(Meta.LaterType.BEFORE_REDRAW, () => {
        stop();
        return GLib.SOURCE_REMOVE;
    });
}

export default class UnderworldExtension extends Extension {
    enable() {
        this._dash = null; // {sessionPath, streamPath, nodeId, connector, monitorIndex, ownerName, ...}
        this._tiles = []; // MetaWindow[] in row order, on the dashboard
        // Tiles locked into a side slot (FEATURES 2.12). The one tile not in this set is the
        // main window, always first in `_tiles`; switching apps only ever replaces it.
        this._locked = new Set();
        // Detached windows still being carried: the slot they came out of (`_slotOf`). Dropped on
        // another window they swap with it. VR detaches a window again once it is let go in
        // mid-air: then it has no slot any more.
        this._origins = new WeakMap();
        // Pinned windows: MetaWindow -> 'left' | 'right' (a copy docked on that wrist in VR)
        // or 'detached' (floating free in VR, off the dashboard). They stay on the dashboard
        // monitor, and keep the stream running, even while the dashboard is closed. One that
        // is not a tile occupies a capture slot after the tiles.
        this._pins = new Map();
        this._cells = new Map(); // MetaWindow -> its cell (windowLayout.js) while VR shows it
        this._pointerWaits = null; // a VR position kept back because a menu is open elsewhere
        this._sizes = new Map(); // MetaWindow -> requested logical dimensions
        this._fresh = new Map(); // MetaWindow -> {since (monotonic us), timer}: joined, not yet at tile size
        this._tileJobs = new Map(); // MetaWindow -> traced dock activation
        this._pendingCorrections = new Set();
        this._corrections = new Map(); // MetaWindow -> {since (monotonic us), count, level, until}
        this._blockedBy = new Map(); // MetaWindow -> why VR can't show it now
        this._stuck = new Map(); // MetaWindow -> {since (monotonic us), attempts, timer}: blocked
        this._settleSources = new Set(); // pending SETTLE_RETRY_MS timeouts
        this._saved = new Map(); // windowId -> saved desktop state
        this._desktopRects = new Map(); // windowId -> last normal desktop rect and work area
        this._natural = new Map(); // windowId -> size and state of the window's first frame
        this._pendingShows = new Map(); // MetaWindow -> first-show and unmanage handlers
        this._restoring ??= new WeakMap(); // MetaWindow -> current desktop restore, including across disable
        this._closingWindows ??= new WeakSet(); // MetaWindow -> pending Underworld close
        this._geomSignals = new Map(); // windowId -> [ [obj, id], ... ]
        this._lastShown = []; // windowIds shown when the dashboard last closed
        this._lastLocked = []; // those of them that were locked
        this._pendingApps = new Map(); // appId -> {expiry (monotonic us), job}
        this._clients = new Map(); // unique bus name -> {exe}: approved with Hello this session
        this._denied = new Set(); // unique bus names the user refused this session
        this._consent = null; // the open consent dialog, if any
        this._held = new Set(); // buttons and keys pressed through the bridge, not yet released
        this._indicator = null;
        this._signalIds = [];
        this._windowSignals = new Map(); // windowId -> [ [obj, id], ... ]
        this._itemsIdle = 0;
        this._layoutIdle = 0;
        this._layoutUrgent = false;
        this._retileIdle = 0;
        this._popupSignals = [];
        this._streams = new WindowStreams(() => this._queueLayout(true), log);
        this._pointer = null;
        this._keyboard = null;
        this._typeQueue = []; // keysyms waiting to be typed by TypeText / PressEnter
        this._typeSource = 0;
        this._textFocusSource = 0;
        this._textFocusPending = this._textFocusSent = null;
        this._textFocusSince = 0;
        this._x11TextFocus = null;
        this._fence = []; // Meta.Barriers around the dashboard monitor
        this._vrInputAt = this._vrPressAt = 0; // monotonic us: VR's last input, and last click or key
        this._openedFrom = new WeakMap(); // new MetaWindow -> {vr, pressed}: where the user was then
        this._vrPointer = null; // {x, y, at (monotonic us), desk: [x, y]}: the last VR motion
        this._dragSurface = null; // the host's window for drags, once it is there
        this._dragSurfaceUp = false;
        this._dragSignals = new Map(); // MetaWindow -> its signal ids for that
        this._timeouts = new Set(); // one-shot GLib timeouts to cancel on disable
        this._layoutRead = null; // GetCurrentState in flight while the dashboard opens
        this._layoutRestore = null; // the running _restoreLayoutAfter
        this._enabled = true;

        this._dbus = Gio.DBusExportedObject.wrapJSObject(IFACE_XML, this);
        this._dbus.export(Gio.DBus.session, OBJECT_PATH);
        this._nameId = Gio.bus_own_name_on_connection(Gio.DBus.session, BUS_NAME,
            Gio.BusNameOwnerFlags.REPLACE, null, () => log(`lost bus name ${BUS_NAME}`));
        // Forget clients when they disconnect.
        this._nameOwnerSub = Gio.DBus.session.signal_subscribe('org.freedesktop.DBus',
            'org.freedesktop.DBus', 'NameOwnerChanged', '/org/freedesktop/DBus', null,
            Gio.DBusSignalFlags.NONE, (_c, _s, _p, _i, _n, params) => {
                const [name, , newOwner] = params.deepUnpack();
                if (newOwner === '' && name.startsWith(':')) {
                    this._clients.delete(name);
                    this._denied.delete(name);
                }
            });

        this._injections = new InjectionManager();
        this._hookDockActivation();
        const appSys = Shell.AppSystem.get_default();
        this._connect(global.backend.get_cursor_tracker(), 'position-invalidated', () => this._deskMouseMoved());
        this._connect(Main.overview, 'hidden', () => this._queueLayout(true));
        this._connect(appSys, 'app-state-changed', () => this._queueItemsChanged());
        this._connect(AppFavorites.getAppFavorites(), 'changed', () => this._queueItemsChanged());
        this._connect(global.display, 'window-created', (_d, w) => this._onWindowCreated(w));
        // Decide at map time, when Mutter has placed the window on its monitor.
        this._stopMapEffectHook = skipEffect('map', w => this._skipMapEffect(w));
        this._stopSizeEffectHook = skipEffect('size-change', w => {
            const monitor = this._dashMonitorIndex();
            return (monitor >= 0 && w.get_monitor() === monitor) ||
                (this._pendingShows.has(w) && this._skipMapEffect(w));
        });
        this._connect(global.display, 'notify::focus-window', () => {
            if (this._x11TextFocus?.window !== global.display.focus_window)
                this._x11TextFocus = null;
            if (this._dash)
                this._queueLayout();
        });
        this._connect(global.display, 'restacked', () => {
            if (this._dash)
                this._queueLayout();
        });
        const ibus = getIBusManager();
        this._connect(ibus, 'focus-in', () => {
            const window = global.display.focus_window;
            if (window?.get_client_type() === Meta.WindowClientType.X11)
                this._x11TextFocus = {window, purpose: Clutter.InputContentPurpose.NORMAL, hints: 0};
        });
        this._connect(ibus, 'focus-out', () => { this._x11TextFocus = null; });
        this._connect(ibus, 'set-content-type', (_manager, purpose, hints) => {
            if (this._x11TextFocus) {
                this._x11TextFocus.purpose = IBUS_PURPOSE[purpose] ?? Clutter.InputContentPurpose.NORMAL;
                this._x11TextFocus.hints = hints;
            }
        });
        this._connect(Main.layoutManager, 'monitors-changed', () => this._onMonitorsChanged());
        for (const w of allWindows()) {
            if (isEligible(w))
                this._watchGeometry(w);
        }
        log('enabled');
    }

    // Clicking a running app in the desktop dock while its window is shown in VR sends the window
    // back to the desktop instead of focusing it on the (invisible) dashboard monitor.
    _hookDockActivation() {
        const vrWindow = w => w && (this._tiles.includes(w) || this._pins.has(w));
        const ext = this;
        this._injections.overrideMethod(Shell.App.prototype, 'activate', original => function (...args) {
            // The app's most recently used window is the one the dock would raise.
            const [top] = this.get_windows();
            if (ext._enabled && vrWindow(top)) {
                ext._returnWindow(top);
                return;
            }
            original.apply(this, args);
        });
        this._injections.overrideMethod(Shell.App.prototype, 'activate_window', original => function (window, ...rest) {
            if (ext._enabled && vrWindow(window)) {
                ext._returnWindow(window);
                return;
            }
            original.call(this, window, ...rest);
        });
    }

    disable() {
        this._injections?.clear();
        this._injections = null;
        this._consent?.finish(false);
        this._cancelTyping();
        this._closeDashboard(true);
        this._enabled = false;
        for (const id of this._timeouts)
            GLib.source_remove(id);
        this._timeouts.clear();
        this._stopMapEffectHook();
        this._stopSizeEffectHook();
        for (const [w, ids] of this._dragSignals)
            ids.forEach(id => w.disconnect(id));
        this._dragSignals.clear();
        this._dragSurface = null;
        for (const w of this._pendingShows.keys())
            this._forgetFirstShow(w);
        this._hideIndicator();
        if (this._nameOwnerSub)
            Gio.DBus.session.signal_unsubscribe(this._nameOwnerSub);
        this._nameOwnerSub = 0;
        this._clients.clear();
        this._denied.clear();
        for (const [obj, id] of this._signalIds)
            obj.disconnect(id);
        this._signalIds = [];
        for (const wid of [...this._windowSignals.keys()])
            this._untrackWindow(wid);
        for (const wid of [...this._geomSignals.keys()])
            this._unwatchGeometry(wid);
        this._sizes.clear();
        this._cancelSettle();
        for (const w of [...this._fresh.keys()])
            this._forgetFresh(w);
        this._forgetStuck();
        this._corrections.clear();
        if (this._itemsIdle)
            GLib.source_remove(this._itemsIdle);
        if (this._layoutIdle)
            GLib.source_remove(this._layoutIdle);
        if (this._retileIdle)
            GLib.source_remove(this._retileIdle);
        this._itemsIdle = this._layoutIdle = this._retileIdle = 0;
        if (this._nameId)
            Gio.bus_unown_name(this._nameId);
        this._nameId = 0;
        this._dbus?.unexport();
        this._dbus = null;
        this._pointer = this._keyboard = null;
        this._x11TextFocus = null;
        log('disabled');
    }

    _connect(obj, signal, fn) {
        this._signalIds.push([obj, obj.connect(signal, fn)]);
    }

    // ---------------------------------------------------------------- callers

    // The headless test shell (tools/headless-shell.sh) trusts every caller. Nowhere else.
    _testTrust() {
        if (!global.backend.is_headless() || !GLib.file_test(TEST_TRUST_PATH, GLib.FileTest.EXISTS))
            return false;
        if (!this._loggedTestTrust) {
            log('headless test shell: trusting every caller');
            this._loggedTestTrust = true;
        }
        return true;
    }

    async _callerPid(sender) {
        const reply = await Gio.DBus.session.call('org.freedesktop.DBus',
            '/org/freedesktop/DBus', 'org.freedesktop.DBus', 'GetConnectionUnixProcessID',
            new GLib.Variant('(s)', [sender]), new GLib.VariantType('(u)'),
            Gio.DBusCallFlags.NONE, -1, null);
        return reply.deepUnpack()[0];
    }

    // The program behind a bus name. The path is only meaningful in our own mount
    // namespace: a Flatpak, Snap or container can put anything at any path inside its own.
    async _callerExe(sender) {
        const pidOf = () => this._callerPid(sender);
        const pid = await pidOf();
        if (GLib.file_read_link(`/proc/${pid}/ns/mnt`) !== GLib.file_read_link('/proc/self/ns/mnt'))
            throw denied('programs in another mount namespace (Flatpak, Snap, containers) cannot use the bridge');
        const exe = GLib.file_read_link(`/proc/${pid}/exe`).replace(/ \(deleted\)$/, '');
        // The sender still owning its name means it is still alive, so the pid was not reused
        // by another process between the two lookups.
        if (await pidOf() !== pid)
            throw denied('caller changed while it was being checked');
        return exe;
    }

    _loadApprovals() {
        try {
            const [, bytes] = GLib.file_get_contents(APPROVALS_PATH);
            const list = JSON.parse(new TextDecoder().decode(bytes));
            return Array.isArray(list) ? list : [];
        } catch {
            return [];
        }
    }

    _saveApprovals(list) {
        GLib.mkdir_with_parents(CONFIG_DIR, 0o700);
        Gio.File.new_for_path(APPROVALS_PATH).replace_contents(
            new TextEncoder().encode(`${JSON.stringify(list, null, 1)}\n`), null, false,
            Gio.FileCreateFlags.PRIVATE | Gio.FileCreateFlags.REPLACE_DESTINATION, null);
    }

    _forgetApprovals() {
        try {
            Gio.File.new_for_path(APPROVALS_PATH).delete(null);
        } catch {}
        log('forgot every approved program; each will ask again next time');
    }

    // Returns the token the client should keep: the one it sent when that still holds, a new
    // one after the user approves it, or '' in the test shell.
    async _hello(sender, savedToken) {
        if (this._clients.has(sender))
            return savedToken;
        if (this._denied.has(sender))
            throw denied('the user refused this program access to the Underworld bridge');
        if (this._testTrust()) {
            this._clients.set(sender, {exe: '(headless test shell)'});
            return '';
        }
        const exe = await this._callerExe(sender);
        const approvals = this._loadApprovals();
        if (savedToken && approvals.some(a => a.exe === exe && a.token_sha256 === sha256(savedToken))) {
            this._clients.set(sender, {exe});
            log(`${sender} (${exe}) presented a valid token`);
            return savedToken;
        }
        if (this._consent)
            throw bridgeError(`${ERR}.Busy`, 'another approval request is waiting for the user');
        const allowed = await this._askConsent(exe);
        if (allowed === null)
            throw bridgeError(`${ERR}.Busy`, 'could not ask the user right now (screen locked?); try again');
        if (!allowed) {
            this._denied.add(sender);
            log(`user denied ${sender} (${exe})`);
            throw denied('the user refused this program access to the Underworld bridge');
        }
        const token = randomToken();
        this._saveApprovals([...approvals.filter(a => a.exe !== exe),
            {exe, token_sha256: sha256(token), approved: GLib.DateTime.new_now_local().format_iso8601()}]);
        this._clients.set(sender, {exe});
        log(`user allowed ${sender} (${exe})`);
        return token;
    }

    // true = allow, false = deny or no answer in time, null = the dialog could not be shown.
    // While it is open the bridge injects no input, so a client cannot click Allow itself.
    _askConsent(exe) {
        return new Promise(resolve => {
            const dialog = new ModalDialog.ModalDialog({destroyOnClose: true});
            dialog.contentLayout.add_child(new Dialog.MessageDialogContent({
                title: 'Allow VR dashboard access?',
                description: `${exe} wants to control the Underworld VR dashboard.\n\n` +
                    'It will be able to see your windows, show them in VR, and send keyboard and ' +
                    'mouse input to the windows on the VR dashboard.\n\n' +
                    'Only allow this if you just started Underworld.',
            }));
            let timer = 0;
            const finish = answer => {
                if (this._consent !== consent)
                    return;
                this._consent = null;
                if (timer)
                    GLib.source_remove(timer);
                timer = 0;
                if (answer !== null)
                    dialog.close();
                resolve(answer);
            };
            const consent = {dialog, finish};
            // No default button: a stray Enter must not allow it.
            dialog.addButton({label: 'Deny', action: () => finish(false), key: Clutter.KEY_Escape});
            dialog.addButton({label: 'Allow', action: () => finish(true)});
            this._consent = consent;
            if (!dialog.open()) {
                dialog.destroy();
                finish(null);
                return;
            }
            timer = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, CONSENT_TIMEOUT_S, () => {
                timer = 0;
                log('consent dialog timed out; denying');
                finish(false);
                return GLib.SOURCE_REMOVE;
            });
        });
    }

    // Approved clients may call anything read-only. `owner`: while a dashboard exists, only
    // the client that opened it may change it or send input.
    async _guard(invocation, fn, {owner = false} = {}) {
        try {
            const sender = invocation.get_sender();
            if (!this._clients.has(sender)) {
                if (!this._testTrust())
                    throw denied('call Hello first');
                this._clients.set(sender, {exe: '(headless test shell)'});
            }
            if (owner && this._dash && this._dash.ownerName !== sender)
                throw denied('the VR dashboard belongs to another client');
            const result = await fn();
            invocation.return_value(result ?? null);
        } catch (e) {
            if (!e.dbusError)
                logError(e, '[underworld] method failed');
            invocation.return_dbus_error(e.dbusError ?? `${ERR}.Failed`, String(e.message ?? e));
        }
    }

    // ---------------------------------------------------------- D-Bus methods

    HelloAsync([savedToken], invocation) {
        this._hello(invocation.get_sender(), savedToken)
            .then(token => invocation.return_value(new GLib.Variant('(s)', [token])))
            .catch(e => {
                if (!e.dbusError)
                    logError(e, '[underworld] Hello failed');
                invocation.return_dbus_error(e.dbusError ?? `${ERR}.Failed`, String(e.message ?? e));
            });
    }

    OpenDashboardAsync([width, height, scale], invocation) {
        this._guard(invocation, async () => {
            const px = v => Number.isInteger(v) && v >= DASH_MIN_PX && v <= DASH_MAX_PX;
            if (!px(width) || !px(height) || !Number.isFinite(scale) ||
                scale < DASH_MIN_SCALE || scale > DASH_MAX_SCALE) {
                throw bridgeError('org.freedesktop.DBus.Error.InvalidArgs',
                    `dashboard must be ${DASH_MIN_PX}-${DASH_MAX_PX} px a side at scale ` +
                    `${DASH_MIN_SCALE}-${DASH_MAX_SCALE} (got ${width}x${height} @${scale})`);
            }
            const nodeId = await this._openDashboard(width, height, scale, invocation.get_sender());
            return new GLib.Variant('(u)', [nodeId]);
        }, {owner: true});
    }

    CloseDashboardAsync(_params, invocation) {
        this._guard(invocation, () => this._closeDashboard(), {owner: true});
    }

    CloseDashboardForExitAsync(_params, invocation) {
        this._guard(invocation, () => this._closeDashboard(true), {owner: true});
    }

    SetDashboardVisibleAsync([visible], invocation) {
        this._guard(invocation, () => {
            if (!this._dash)
                return;
            // Only change whether new desktop windows can join the dashboard.
            // Keep the monitor, placements and stream untouched.
            this._dash.hidden = !visible;
            if (!visible) {
                this._cancelTyping();
                this._releaseHeld();
            }
            this._queueLayout();
        }, {owner: true});
    }

    SetDashboardScaleAsync([scale], invocation) {
        this._guard(invocation, async () => {
            const dash = this._dash;
            if (!dash?.connector || !Number.isFinite(scale) || scale < DASH_MIN_SCALE || scale > DASH_MAX_SCALE)
                throw new Error('invalid dashboard scale or no dashboard');
            while (dash.layoutTask)
                await dash.layoutTask;
            if (dash !== this._dash)
                throw new Error('dashboard closed');
            if (scale === dash.scale) {
                dash.preferredScale = scale;
                return;
            }
            dash.rescaling = true;
            try {
                await this._ensureLayout(scale);
                if (dash !== this._dash || Math.abs(dash.scale - scale) > 0.00001)
                    throw new Error('dashboard scale could not be applied');
            } finally {
                dash.rescaling = false;
                if (dash === this._dash)
                    this._retile();
            }
        }, {owner: true});
    }

    LockWindowAsync([id, slot], invocation) {
        this._guard(invocation, () => this._lockWindow(id, slot), {owner: true});
    }

    ListItemsAsync(_params, invocation) {
        this._guard(invocation, () => new GLib.Variant('(s)', [JSON.stringify(this._items())]));
    }

    ActivateItemAsync([itemId], invocation) {
        this._guard(invocation, () => this._activateItem(itemId), {owner: true});
    }

    ActivateItemTracedAsync([itemId, job], invocation) {
        this._guard(invocation, () => {
            const now = GLib.get_monotonic_time();
            if (!Number.isSafeInteger(job) || job <= 0 || job > now || now - job > 30 * GLib.USEC_PER_SEC)
                job = 0;
            activationStage(job, 'shell_received');
            this._activateItem(itemId, job);
        }, {owner: true});
    }

    HideWindowAsync([id], invocation) {
        this._guard(invocation, () => {
            const w = this._shownWindow(id);
            if (w)
                this._returnWindow(w);
        }, {owner: true});
    }

    _returnWindow(w) {
        this._pins.delete(w);
        this._origins.delete(w);
        this._hideWindow(w, false);
        if (this._dash?.viewClosed && this._pins.size === 0)
            this._closeDashboard(true);
        else
            this._retile();
    }

    HideAllAsync(_params, invocation) {
        this._guard(invocation, () => {
            for (const w of [...this._tiles])
                this._hideWindow(w, false);
            this._retile();
        }, {owner: true});
    }

    // The largest a window can be made in VR, logical px.
    _largestSize() {
        const {width, height, scale} = this._dash;
        return {width: Math.floor(1.25 * width / scale), height: Math.floor(1.4 * height / scale)};
    }

    _resizeLimits(w) {
        const most = this._largestSize();
        const [, minW, minH] = w.get_min_size?.() ?? [false, 0, 0];
        const [, maxW, maxH] = w.get_max_size?.() ?? [false, 0, 0];
        const bound = (min, max, floor, cap) => {
            const upper = Math.max(min, Math.min(max || cap, cap));
            return [Math.min(upper, Math.max(min, floor)), upper];
        };
        const [x1, x2] = bound(minW, maxW, 320, most.width);
        const [y1, y2] = bound(minH, maxH, 200, most.height);
        return {min: [x1, y1], max: [x2, y2]};
    }

    // A window VR shows: a tile or a pinned window.
    _shownWindow(id) {
        return this._tiles.find(t => id === `win:${windowId(t)}`) ??
            [...this._pins.keys()].find(t => id === `win:${windowId(t)}`);
    }

    // Ask the app to close the window, like its own close button (it may still ask
    // about unsaved work). Only windows shown in VR can be closed this way.
    CloseWindowAsync([id], invocation) {
        this._guard(invocation, async () => {
            const w = this._shownWindow(id);
            if (!w || this._closingWindows.has(w))
                return;
            this._closingWindows.add(w);
            let unmanaging = false;
            const signal = w.connect('unmanaging', () => { unmanaging = true; });
            try {
                const pinned = this._pins.delete(w);
                const restore = this._hideWindow(w, true, {forClose: true});
                if (pinned && this._dash?.viewClosed && this._pins.size === 0)
                    this._closeDashboard(true);
                await restore;
                if (!unmanaging) {
                    log(`requesting close for ${windowId(w)} after desktop restore`);
                    w.delete(global.get_current_time());
                }
            } finally {
                w.disconnect(signal);
                this._closingWindows.delete(w);
            }
        }, {owner: true});
    }

    SetPinAsync([id, mode], invocation) {
        this._guard(invocation, () => this._setPin(id, mode), {owner: true});
    }

    ResizeWindowAsync([id, width, height], invocation) {
        this._guard(invocation, () => {
            const w = this._shownWindow(id);
            if (!w || !this._dash || !w.allows_resize())
                return;
            const {min, max} = this._resizeLimits(w);
            this._sizes.set(w, {
                width: Math.max(min[0], Math.min(width, max[0])),
                height: Math.max(min[1], Math.min(height, max[1])),
            });
            if (this._tiles.includes(w))
                this._markFresh(w);
            this._retile();
        }, {owner: true});
    }

    GetLayoutAsync(_params, invocation) {
        this._guard(invocation, () => new GLib.Variant('(s)', [JSON.stringify(this._layout())]));
    }

    // ------------------------------------------------------------------ input
    //
    // VR input only reaches the dashboard monitor: the pointer is kept inside it, clicks and
    // scrolls need the pointer there, and keys need the focused window there. Nothing gets
    // through while a shell modal holds the input (a password prompt, the lock screen, the
    // consent dialog). Releases always go through, so nothing stays stuck down.

    // The dashboard monitor when VR input may go to it now, else null.
    _inputMonitor() {
        if (!this._dash)
            return null;
        this._leaveOverview();
        if (this._consent || Main.modalCount > 0)
            return null;
        return this._dashMonitor();
    }

    _pointerOn(mon) {
        const [x, y] = global.get_pointer();
        return x >= mon.x && y >= mon.y && x < mon.x + mon.width && y < mon.y + mon.height;
    }

    _focusOnDashboard() {
        const w = global.display.focus_window;
        return Boolean(w) && w.get_monitor() === this._dashMonitorIndex();
    }

    _dashboardTextFocus() {
        const window = global.display.focus_window;
        const monitor = this._dashMonitorIndex();
        const actor = global.stage.get_key_focus();
        if (monitor < 0 || window?.get_monitor() !== monitor || (actor && actor !== global.stage))
            return null;

        let purpose;
        if (window.get_client_type() === Meta.WindowClientType.X11) {
            const focus = this._x11TextFocus;
            if (focus?.window !== window || (focus.hints & IBus.InputHints.INHIBIT_OSK))
                return null;
            purpose = focus.purpose;
        } else {
            const im = Main.inputMethod;
            if (!im?.currentFocus?.is_focused() || (im.content_hints & Clutter.InputContentHintFlags.INHIBIT_OSK))
                return null;
            purpose = im.content_purpose;
        }
        return {id: `win:${windowId(window)}`, purpose: purpose ?? 0};
    }

    _startTextFocus() {
        // Clutter exposes Wayland text focus through the Shell input method's accessor.
        // It has no focus-changed signal, and input-panel-state is a visibility request.
        this._textFocusSource = GLib.timeout_add(GLib.PRIORITY_DEFAULT, TEXT_FOCUS_SAMPLE_MS, () => {
            const focus = this._dashboardTextFocus();
            const now = GLib.get_monotonic_time();
            const pending = this._textFocusPending;
            if (focus?.id !== pending?.id || focus?.purpose !== pending?.purpose) {
                this._textFocusPending = focus;
                this._textFocusSince = now;
            } else if (now - this._textFocusSince >= TEXT_FOCUS_DEBOUNCE_US) {
                this._publishTextFocus(focus);
            }
            return GLib.SOURCE_CONTINUE;
        });
    }

    _publishTextFocus(focus) {
        const previous = this._textFocusSent;
        if (focus?.id === previous?.id && focus?.purpose === previous?.purpose)
            return;
        this._textFocusSent = focus;
        this._emitToClients('TextFocus', new GLib.Variant('(bsu)',
            [Boolean(focus), focus?.id ?? previous.id, focus?.purpose ?? 0]));
    }

    _stopTextFocus() {
        if (this._textFocusSource)
            GLib.source_remove(this._textFocusSource);
        this._textFocusSource = 0;
        this._textFocusPending = null;
        this._publishTextFocus(null);
    }

    // Whether a press or release of `what` may go out now; tracks what is held down.
    _mayPress(what, pressed, allowedNow) {
        if (!pressed)
            return this._held.delete(what);
        if (!allowedNow || this._held.has(what))
            return false;
        this._held.add(what);
        return true;
    }

    _releaseHeld() {
        const now = GLib.get_monotonic_time();
        for (const what of this._held) {
            const [kind, code] = [what[0], Number(what.slice(2))];
            try {
                if (kind === 'b')
                    this._pointer?.notify_button(now, code, Clutter.ButtonState.RELEASED);
                else if (kind === 'k')
                    this._keyboard?.notify_key(now, code, Clutter.KeyState.RELEASED);
                else
                    this._keyboard?.notify_keyval(now, code, Clutter.KeyState.RELEASED);
            } catch {}
        }
        this._held.clear();
    }

    PointerMotionAsync([x, y], invocation) {
        this._guard(invocation, () => {
            const mon = this._inputMonitor();
            if (!mon || !Number.isFinite(x) || !Number.isFinite(y))
                return;
            this._pointerWaits = null;
            this._pointWindow(mon, x, y);
        }, {owner: true});
    }

    // Moves the pointer to a position from VR. The window it is on has to be on top, as all of
    // them lie in the same place. While another window has a menu open, passing over this one
    // must not cover the menu: the position is kept until VR clicks (`force`).
    _pointWindow(mon, x, y, force = false) {
        this._lowerDragSurface();
        const at = fromCell(x);
        const w = this._windowInCell(at.cell);
        if (!w)
            return;
        const top = this._topWindow();
        if (w !== top) {
            const menu = !force && this._popups().find(p => p.menu && p.parent === top);
            if (menu) {
                this._pointerWaits = {x, y};
                return;
            }
            w.raise();
        }
        const cx = Math.min(Math.max(at.x, 0), mon.width - 1);
        const cy = Math.min(Math.max(y, 0), mon.height - 1);
        this._vrPointerTo(mon, mon.x + cx, mon.y + cy);
    }

    // ---- drag and drop with VR
    //
    // While a button is held and the laser is off every window, the host asks for its own window
    // to come up under the pointer, which stays where it is. A drag from an app is then over it;
    // any other use of the button (selecting text, a slider) goes on as if nothing had happened,
    // since the app that got the press keeps the pointer until the release.

    _keepDragSurfaceAside(w) {
        const focused = global.display.focus_window;
        // Again when it is shown: that puts a window on top.
        const aside = () => {
            if (!isDragSurface(w))
                return;
            this._dragSurface = w;
            w.hide_from_window_list?.();
            w.stick();
            this._lowerDragSurface(true);
            if (global.display.focus_window === w && focused)
                focused.activate(global.get_current_time());
        };
        const ids = ['notify::wm-class', 'shown'].map(signal => w.connect(signal, aside));
        ids.push(w.connect('unmanaged', () => {
            this._dragSignals.delete(w);
            if (this._dragSurface === w)
                this._dragSurface = null;
        }));
        this._dragSignals.set(w, ids);
        aside();
    }

    _lowerDragSurface(force = false) {
        const mon = this._dashMonitor();
        if (!this._dragSurface || !(force || this._dragSurfaceUp))
            return;
        this._dragSurfaceUp = false;
        if (mon)
            this._dragSurface.move_frame(false, mon.x, mon.y);
        this._dragSurface.lower();
    }

    DragSurfaceAsync([up], invocation) {
        this._guard(invocation, async () => {
            const mon = up ? this._inputMonitor() : null;
            const w = this._dragSurface;
            const pid = w && await this._callerPid(invocation.get_sender());
            // The desk's mouse may have taken the pointer back since VR last moved it.
            if (mon && w && w.get_pid() === pid && this._held.size === 0 && !this._pointerOn(mon))
                await this._fetchPointer(mon);
            if (!mon || !w || w.get_pid() !== pid || !this._pointerOn(mon)) {
                this._lowerDragSurface();
                return new GLib.Variant('(b)', [false]);
            }
            const [x, y] = global.get_pointer();
            const {width, height} = w.get_frame_rect();
            const within = (v, from, size, room) => Math.round(Math.min(Math.max(v - size / 2, from), from + room - size));
            w.move_frame(false, within(x, mon.x, width, mon.width), within(y, mon.y, height, mon.height));
            w.raise();
            this._dragSurfaceUp = true;
            // The pointer has to move for the window under it to be looked up again, and not
            // before the new stacking is in place.
            await new Promise(done => global.compositor.get_laters().add(Meta.LaterType.BEFORE_REDRAW, () => {
                done();
                return GLib.SOURCE_REMOVE;
            }));
            this._noteVrInput();
            for (const nudge of [x > mon.x + 1 ? -1 : 1, 0])
                this._pointerDevice().notify_absolute_motion(GLib.get_monotonic_time(), x + nudge, y);
            return new GLib.Variant('(b)', [true]);
        }, {owner: true});
    }

    _cellOf(w) {
        if (!this._cells.has(w))
            this._cells.set(w, freeCell(new Set(this._cells.values())));
        return this._cells.get(w);
    }

    _windowInCell(cell) {
        for (const [w, c] of this._cells) {
            if (c === cell && (this._tiles.includes(w) || this._pins.has(w)))
                return w;
        }
        return null;
    }

    // The uppermost of the windows VR shows.
    _topWindow() {
        const shown = [...new Set([...this._tiles, ...this._pins.keys()])].filter(w => !w.minimized);
        return global.display.sort_windows_by_stacking(shown).at(-1) ?? null;
    }

    PointerButtonAsync([button, pressed], invocation) {
        this._guard(invocation, () => {
            const mon = pressed ? this._inputMonitor() : null;
            if (mon && this._pointerWaits) {
                const {x, y} = this._pointerWaits;
                this._pointerWaits = null;
                this._pointWindow(mon, x, y, true);
            }
            if (!this._mayPress(`b:${button}`, pressed, mon && this._pointerOn(mon)))
                return;
            this._noteVrInput(pressed);
            this._pointerDevice().notify_button(GLib.get_monotonic_time(), button,
                pressed ? Clutter.ButtonState.PRESSED : Clutter.ButtonState.RELEASED);
        }, {owner: true});
    }

    PointerScrollAsync([dx, dy], invocation) {
        this._guard(invocation, () => {
            const mon = this._inputMonitor();
            if (!mon || this._pointerWaits || !this._pointerOn(mon) || !Number.isFinite(dx) || !Number.isFinite(dy))
                return;
            this._noteVrInput();
            this._pointerDevice().notify_scroll_continuous(GLib.get_monotonic_time(), dx, dy,
                Clutter.ScrollSource.CONTINUOUS, Clutter.ScrollFinishFlags.NONE);
        }, {owner: true});
    }

    KeyAsync([keyval, pressed], invocation) {
        this._guard(invocation, () => {
            const ok = pressed && this._inputMonitor() && this._focusOnDashboard();
            if (!this._mayPress(`v:${keyval}`, pressed, ok))
                return;
            this._noteVrInput(pressed);
            this._keyboardDevice().notify_keyval(GLib.get_monotonic_time(), keyval,
                pressed ? Clutter.KeyState.PRESSED : Clutter.KeyState.RELEASED);
        }, {owner: true});
    }

    // The Activities overview spans every monitor; while the user is working in VR it would
    // replace the dashboard's contents and swallow typing, so keep it closed.
    _leaveOverview() {
        if (Main.overview.visible)
            Main.overview.hide();
    }

    KeyCodeAsync([keycode, pressed], invocation) {
        this._guard(invocation, () => {
            const ok = pressed && this._inputMonitor() && this._focusOnDashboard();
            if (!this._mayPress(`k:${keycode}`, pressed, ok))
                return;
            this._noteVrInput(pressed);
            this._keyboardDevice().notify_key(GLib.get_monotonic_time(), keycode,
                pressed ? Clutter.KeyState.PRESSED : Clutter.KeyState.RELEASED);
        }, {owner: true});
    }

    // Bring a window shown in VR to the front and give it keyboard focus.
    FocusWindowAsync([id], invocation) {
        this._guard(invocation, () => {
            const w = this._shownWindow(id);
            if (!w)
                throw bridgeError(`${ERR}.UnknownWindow`, `unknown window ${id}`);
            const activate = () => w.activate(global.get_current_time());
            if (w.minimized) {
                skipVisibilityEffect(w, 'unminimize');
                withoutWindowEffect(w, activate);
            } else {
                activate();
            }
            this._queueLayout();
        }, {owner: true});
    }

    // Type text into the focused window (which must be on the dashboard monitor), a character
    // every few ms from the main loop. Keysyms: ASCII and Latin-1 as they are, anything else
    // as a Unicode keysym (0x01000000 + code point); Mutter's virtual keyboard gives a keysym
    // that is not in the current keymap a spare keycode for the moment it is pressed.
    // Newline is Return and tab is Tab; other control characters are skipped.
    TypeTextAsync([text], invocation) {
        this._guard(invocation, () => {
            const chars = Array.from(text);
            if (chars.length > TYPE_MAX_CHARS) {
                throw bridgeError('org.freedesktop.DBus.Error.InvalidArgs',
                    `text is ${chars.length} characters; the limit is ${TYPE_MAX_CHARS}`);
            }
            const keys = [];
            for (const ch of chars) {
                const cp = ch.codePointAt(0);
                if (cp === 0x0a)
                    keys.push(Clutter.KEY_Return);
                else if (cp === 0x09)
                    keys.push(Clutter.KEY_Tab);
                else if ((cp >= 0x20 && cp <= 0x7e) || (cp >= 0xa0 && cp <= 0xff))
                    keys.push(cp);
                else if (cp > 0xff && !(cp >= 0xd800 && cp <= 0xdfff) && cp <= 0x10ffff)
                    keys.push(0x01000000 + cp);
            }
            this._enqueueKeys(keys);
        }, {owner: true});
    }

    // Press and release Return, in order with any text still being typed.
    PressEnterAsync(_params, invocation) {
        this._guard(invocation, () => this._enqueueKeys([Clutter.KEY_Return]), {owner: true});
    }

    _enqueueKeys(keys) {
        if (!this._inputMonitor() || !this._focusOnDashboard())
            throw bridgeError(`${ERR}.NoFocus`, 'the focused window is not on the VR dashboard');
        if (this._typeQueue.length + keys.length > TYPE_PENDING_MAX)
            throw bridgeError(`${ERR}.Busy`, 'still typing earlier text; try again shortly');
        this._typeQueue.push(...keys);
        if (this._typeSource || keys.length === 0)
            return;
        this._typeSource = GLib.timeout_add(GLib.PRIORITY_DEFAULT, TYPE_INTERVAL_MS, () => {
            // Stop if the input is no longer allowed or the focus left the dashboard.
            if (!this._typeQueue.length || !this._inputMonitor() || !this._focusOnDashboard()) {
                this._typeQueue = [];
                this._typeSource = 0;
                return GLib.SOURCE_REMOVE;
            }
            const keyval = this._typeQueue.shift();
            try {
                const kb = this._keyboardDevice();
                this._noteVrInput(true);
                kb.notify_keyval(GLib.get_monotonic_time(), keyval, Clutter.KeyState.PRESSED);
                kb.notify_keyval(GLib.get_monotonic_time(), keyval, Clutter.KeyState.RELEASED);
            } catch (e) {
                logError(e, '[underworld] typing');
                this._typeQueue = [];
            }
            if (this._typeQueue.length)
                return GLib.SOURCE_CONTINUE;
            this._typeSource = 0;
            return GLib.SOURCE_REMOVE;
        });
    }

    _cancelTyping() {
        this._typeQueue = [];
        if (this._typeSource)
            GLib.source_remove(this._typeSource);
        this._typeSource = 0;
    }

    _keyboardDevice() {
        if (!this._keyboard) {
            const seat = global.stage.context.get_backend().get_default_seat();
            this._keyboard = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
        }
        return this._keyboard;
    }

    _pointerDevice() {
        if (!this._pointer) {
            const seat = global.stage.context.get_backend().get_default_seat();
            this._pointer = seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
        }
        return this._pointer;
    }

    // ---- the desk mouse stays off the dashboard monitor
    //
    // Nobody can see that monitor at the desk. One-way barriers keep the mouse from sliding
    // onto it; after VR has moved the pointer there, the first nudge of the mouse brings it back.

    _fencePointer() {
        this._unfencePointer();
        const mon = this._dashMonitor();
        if (!mon)
            return;
        const {x, y, width, height} = mon;
        const {POSITIVE_X, NEGATIVE_X, POSITIVE_Y, NEGATIVE_Y} = Meta.BarrierDirection;
        // It lies right of or below the others. The pointer stops on the line itself, so the
        // line is the last visible pixel. `directions` are the ones let through: all but inwards
        // (a diagonal move needs both of its directions).
        if (x > 0) {
            this._fence.push(new Meta.Barrier({backend: global.backend,
                x1: x - 1, x2: x - 1, y1: y, y2: y + height,
                directions: NEGATIVE_X | POSITIVE_Y | NEGATIVE_Y}));
        }
        if (y > 0) {
            this._fence.push(new Meta.Barrier({backend: global.backend,
                x1: x, x2: x + width, y1: y - 1, y2: y - 1,
                directions: NEGATIVE_Y | POSITIVE_X | NEGATIVE_X}));
        }
    }

    _unfencePointer() {
        for (const barrier of this._fence)
            barrier.destroy();
        this._fence = [];
    }

    // To the middle of the monitor; it takes the input thread a moment.
    async _fetchPointer(mon) {
        this._vrPointerTo(mon, mon.x + mon.width / 2, mon.y + mon.height / 2);
        for (let i = 0; i < 15 && !this._pointerOn(mon); i++) {
            await new Promise(done => {
                const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 10, () => {
                    this._timeouts.delete(id);
                    done();
                    return GLib.SOURCE_REMOVE;
                });
                this._timeouts.add(id);
            });
        }
    }

    _vrPointerTo(mon, x, y) {
        this._noteVrInput();
        const inside = this._pointerOn(mon);
        const desk = inside ? this._vrPointer?.desk ?? null : global.get_pointer().slice(0, 2);
        // The barriers stop VR's jump onto the monitor as well.
        if (!inside)
            this._unfencePointer();
        else if (this._fence.length === 0)
            this._fencePointer();
        const target = {x, y, at: GLib.get_monotonic_time(), desk};
        this._vrPointer = target;
        this._pointerDevice().notify_absolute_motion(GLib.get_monotonic_time(), x, y);
        if (inside)
            return;
        // The input thread may still have clipped the jump at the barrier: send it once more.
        const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 30, () => {
            this._timeouts.delete(id);
            if (this._vrPointer === target)
                this._pointerDevice().notify_absolute_motion(GLib.get_monotonic_time(), x, y);
            return GLib.SOURCE_REMOVE;
        });
        this._timeouts.add(id);
    }

    _noteVrInput(press = false) {
        this._vrInputAt = GLib.get_monotonic_time();
        if (press)
            this._vrPressAt = this._vrInputAt;
    }

    // Whether the last input of all came from VR, and whether it clicked or typed there recently.
    // The idle time counts the desk's devices as well as VR's virtual ones.
    _inputOrigin() {
        const now = GLib.get_monotonic_time();
        const last = now - global.backend.get_core_idle_monitor().get_idletime() * 1000;
        return {
            vr: this._vrInputAt > 0 && last - this._vrInputAt < DESK_INPUT_MS * 1000,
            pressed: this._vrPressAt > 0 && now - this._vrPressAt < VR_LAUNCH_S * GLib.USEC_PER_SEC,
        };
    }

    // Where a new window that VR's launcher did not ask for goes: to VR if the user was working
    // there when it appeared and it was opened from there (just after a click or key press, or by
    // an app VR shows), else to the desktop.
    _opensInVr(w) {
        const from = this._openedFrom.get(w);
        if (!from?.vr)
            return false;
        if (from.pressed)
            return true;
        const tracker = Shell.WindowTracker.get_default();
        const app = tracker.get_window_app(w);
        return [...this._tiles, ...this._pins.keys()].some(shown =>
            (app && tracker.get_window_app(shown) === app) || (w.get_pid() > 0 && shown.get_pid() === w.get_pid()));
    }

    _deskMouseMoved() {
        const vr = this._vrPointer;
        const mon = vr && this._dashMonitor();
        if (!mon || GLib.get_monotonic_time() - vr.at < VR_POINTER_MS * 1000)
            return;
        if (this._fence.length === 0)
            this._fencePointer();
        const [x, y] = global.get_pointer();
        if (this._held.size === 0 && this._pointerOn(mon) && Math.hypot(x - vr.x, y - vr.y) > 2)
            this._returnPointer();
    }

    // Back to where the pointer was at the desk before VR took it.
    _returnPointer() {
        const mon = this._dashMonitor();
        if (!mon || !this._pointerOn(mon))
            return;
        const main = Main.layoutManager.primaryMonitor;
        const [x, y] = this._vrPointer?.desk ?? [main.x + main.width / 2, main.y + main.height / 2];
        this._vrPointer = null;
        this._pointerDevice().notify_absolute_motion(GLib.get_monotonic_time(), x, y);
    }

    // ------------------------------------------------------- dashboard monitor

    _existingVirtualConnectors() {
        const mm = global.backend.get_monitor_manager();
        const found = [];
        for (let i = 0; i < 32; i++) {
            const c = `Meta-${i}`;
            if (mm.get_monitor_for_connector(c) >= 0)
                found.push(c);
        }
        return found;
    }

    async _openDashboard(width, height, scale, ownerName) {
        if (this._dash) {
            if (this._dash.hidden) {
                this._dash.hidden = false;
                this._queueLayout();
            }
            if (this._dash.viewClosed) {
                // Closed with pinned windows: the stream never stopped. Show the dashboard again.
                log('reopening dashboard; stream kept for pinned windows');
                this._dash.viewClosed = false;
                this._restoreLastShown();
                this._retile();
                this._queueItemsChanged();
            } else {
                log('dashboard already open; returning existing stream');
            }
            return this._dash.nodeId;
        }
        const conn = Gio.DBus.session;
        const sc = 'org.gnome.Mutter.ScreenCast';
        // The desktop's layout as it is now, to keep once the dashboard monitor joins it.
        // A second open while this one reads it waits for the first.
        if (this._layoutRead)
            return this._layoutRead.then(() => this._openDashboard(width, height, scale, ownerName));
        let layout = null;
        const read = this._displayState();
        this._layoutRead = read.catch(() => {});
        try {
            layout = snapshotLayout(await read, this._existingVirtualConnectors());
        } catch (e) {
            logError(e, '[underworld] could not read the monitor layout');
        } finally {
            this._layoutRead = null;
        }
        if (this._dash)
            return this._openDashboard(width, height, scale, ownerName);
        const x11Rects = this._x11Rects();
        const dash = {
            x11Rects, // X11 windows before the monitor joined; null once they have settled
            returned: new Map(), // MetaWindow -> desktop rect of windows put back by the close
            width, height, scale, preferredScale: scale, ownerName, hidden: false,
            knownConnectors: this._existingVirtualConnectors(),
            connector: null,
            layout, // snapshot of the other monitors (displayLayout.js)
            placed: null, // where _ensureLayout last put the dashboard monitor
            layoutTask: null,
            rescaling: false,
            scales: [],
            gap: Math.round(2 * TILE_GAP / scale),
            monitorSize: null, // physical px asked of the monitor so far; only grows
            layoutAgain: false,
            nodeId: 0,
            subscriptions: [],
            restores: new Set(),
            watchId: 0,
        };
        this._dash = dash;
        this._startTextFocus();

        const [sessionPath] = (await conn.call(sc, '/org/gnome/Mutter/ScreenCast', sc, 'CreateSession',
            new GLib.Variant('(a{sv})', [{}]), new GLib.VariantType('(o)'),
            Gio.DBusCallFlags.NONE, -1, null)).deepUnpack();
        dash.sessionPath = sessionPath;

        const [streamPath] = (await conn.call(sc, sessionPath, `${sc}.Session`, 'RecordVirtual',
            // cursor-mode 0 (hidden): the OpenXR laser marks the hit point.
            new GLib.Variant('(a{sv})', [{'cursor-mode': new GLib.Variant('u', 0)}]),
            new GLib.VariantType('(o)'), Gio.DBusCallFlags.NONE, -1, null)).deepUnpack();
        dash.streamPath = streamPath;

        const nodePromise = new Promise((resolve, reject) => {
            const id = conn.signal_subscribe(sc, `${sc}.Stream`, 'PipeWireStreamAdded', streamPath, null,
                Gio.DBusSignalFlags.NONE, (_c, _s, _p, _i, _n, params) => resolve(params.deepUnpack()[0]));
            dash.subscriptions.push(id);
            GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 10, () => {
                reject(new Error('timed out waiting for the PipeWire stream'));
                return GLib.SOURCE_REMOVE;
            });
        });
        dash.subscriptions.push(conn.signal_subscribe(sc, `${sc}.Session`, 'Closed', sessionPath, null,
            Gio.DBusSignalFlags.NONE, () => {
                log('screencast session closed by mutter');
                if (this._dash === dash)
                    this._closeDashboard(true);
            }));

        await conn.call(sc, sessionPath, `${sc}.Session`, 'Start', null, null, Gio.DBusCallFlags.NONE, -1, null);
        dash.nodeId = await nodePromise;

        // Crash safety: if the VR app disappears, put everything back.
        if (ownerName) {
            dash.watchId = Gio.bus_watch_name_on_connection(conn, ownerName, Gio.BusNameWatcherFlags.NONE,
                null, () => {
                    log(`owner ${ownerName} vanished; closing dashboard`);
                    if (this._dash === dash)
                        this._closeDashboard(true);
                });
        }
        log(`dashboard stream ready: node ${dash.nodeId} (${width}x${height} @${scale}x)`);
        if (this._dash === dash)
            this._showIndicator();
        // The monitor itself appears once the consumer connects; see _onMonitorsChanged.
        return dash.nodeId;
    }

    // `force`: also put pinned windows back and stop the stream (VR gone, extension off).
    // Otherwise, with pinned windows, only the dashboard view closes: its other windows go
    // back to the desktop and the pinned ones stay on the monitor for VR.
    _closeDashboard(force = false) {
        const dash = this._dash;
        if (!dash || (!force && dash.viewClosed && this._pins.size > 0))
            return;
        this._cancelTyping();
        this._releaseHeld();
        this._cancelSettle();
        if (this._retileIdle)
            GLib.source_remove(this._retileIdle);
        this._retileIdle = 0;
        this._pendingCorrections.clear();
        if (!force && this._pins.size > 0) {
            this._rememberShown();
            for (const w of [...this._tiles])
                this._hideWindow(w, false, {closingDashboard: true});
            this._tiles = [];
            this._locked.clear();
            dash.viewClosed = true;
            log(`dashboard view closed; ${this._pins.size} pinned window(s) stay in VR`);
            this._retile();
            this._queueItemsChanged();
            return;
        }
        dash.returned.clear();
        if (!dash.viewClosed)
            this._rememberShown();
        for (const w of [...this._tiles])
            this._hideWindow(w, false, {closingDashboard: true});
        this._tiles = [];
        this._locked.clear();
        for (const w of [...this._pins.keys()]) {
            this._pins.delete(w);
            this._restoreFromMonitor(w);
        }
        this._hideIndicator();
        this._streams.stopAll();
        this._cells.clear();
        this._pointerWaits = null;
        this._dash = null;
        this._stopTextFocus();
        this._pendingApps.clear();
        for (const [obj, id] of this._popupSignals ?? []) {
            try {
                obj.disconnect(id);
            } catch {}
        }
        this._popupSignals = [];
        this._returnPointer();
        this._unfencePointer();
        this._vrPointer = null;
        this._removeBlackout();
        const conn = Gio.DBus.session;
        for (const id of dash.subscriptions)
            conn.signal_unsubscribe(id);
        if (dash.watchId)
            Gio.bus_unwatch_name(dash.watchId);
        log(`dashboard closed; remembered ${this._lastShown.length} window(s)`);
        this._emitLayout();
        this._queueItemsChanged();
        // Keep the monitor alive while pending restores finish their bounded
        // resize retries. Dropping it can trigger Mutter's own migration.
        return Promise.allSettled(dash.restores).then(() => {
            // Every window is back on the desktop, and the monitor still exists.
            // For those that came from VR, go by where they belong: some are still settling.
            const x11Rects = this._enabled ? this._x11Rects() : new Map();
            for (const w of x11Rects.keys()) {
                if (dash.returned.has(w))
                    x11Rects.set(w, dash.returned.get(w));
            }
            if (dash.sessionPath)
                conn.call('org.gnome.Mutter.ScreenCast', dash.sessionPath, 'org.gnome.Mutter.ScreenCast.Session',
                    'Stop', null, null, Gio.DBusCallFlags.NONE, -1, null)
                    .catch(() => {})
                    .then(() => {
                        if (this._enabled && !this._dash)
                            this._keepX11Rects(x11Rects);
                        return this._restoreLayoutAfter(dash);
                    });
        });
    }

    _dashMonitorIndex() {
        if (!this._dash?.connector)
            return -1;
        return global.backend.get_monitor_manager().get_monitor_for_connector(this._dash.connector);
    }

    _dashMonitor() {
        const i = this._dashMonitorIndex();
        return i >= 0 ? Main.layoutManager.monitors[i] : null;
    }

    _onMonitorsChanged() {
        const dash = this._dash;
        if (!dash)
            return;
        if (!dash.connector) {
            const fresh = this._existingVirtualConnectors().filter(c => !dash.knownConnectors.includes(c));
            if (fresh.length === 0)
                return;
            dash.connector = fresh[fresh.length - 1];
            log(`dashboard monitor is ${dash.connector}`);
            GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
                if (this._dash === dash)
                    this._onDashboardMonitorReady(dash);
                return GLib.SOURCE_REMOVE;
            });
            return;
        }
        if (this._dashMonitorIndex() < 0) {
            log('dashboard monitor went away');
            return;
        }
        GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
            if (this._dash !== dash)
                return GLib.SOURCE_REMOVE;
            const trace = dash.resizeTrace;
            const mon = this._dashMonitor();
            if (trace && mon && Math.abs(mon.width * dash.scale - trace.width) <= dash.scale &&
                Math.abs(mon.height * dash.scale - trace.height) <= dash.scale) {
                activationStage(trace.job, 'monitor_at_requested_size');
                dash.resizeTrace = null;
            }
            this._ensureLayout().catch(e => logError(e, '[underworld] monitor layout')).then(() => {
                if (this._dash === dash) {
                    this._hideBackground();
                    this._fencePointer();
                    this._retile();
                }
            });
            return GLib.SOURCE_REMOVE;
        });
    }

    async _onDashboardMonitorReady(dash) {
        this._leaveOverview();
        try {
            await this._ensureLayout();
        } catch (e) {
            logError(e, '[underworld] could not lay out the dashboard monitor');
        }
        if (this._dash !== dash)
            return;
        this._keepX11Rects(dash.x11Rects, {}, () => (dash.x11Rects = null));
        this._hideBackground();
        this._fencePointer();
        this._restoreLastShown();
        this._retile();
    }

    _rememberShown() {
        this._lastShown = this._tiles.map(windowId);
        this._lastLocked = this._tiles.filter(w => this._locked.has(w)).map(windowId);
    }

    // Bring back exactly what was shown last time: the main window and the locked ones
    // (detached windows stay detached).
    _restoreLastShown() {
        const byId = new Map(allWindows().map(w => [windowId(w), w]));
        for (const id of this._lastShown) {
            const w = byId.get(id);
            if (w && isEligible(w) && this._pins.get(w) !== 'detached')
                this._showWindow(w, false, 0, this._lastLocked.includes(id));
        }
    }

    // ------------------------------------------------------------------ pins

    _setPin(id, mode) {
        if (!this._dash)
            throw new Error('dashboard is not open');
        const w = this._shownWindow(id);
        if (!w)
            throw new Error(`unknown window ${id}`);
        if (!['', 'left', 'right', 'detached'].includes(mode))
            throw new Error(`bad pin mode ${mode}`);
        const before = this._pins.get(w) ?? '';
        if (before === mode) {
            if (this._origins.delete(w))
                this._queueLayout(true);
            return;
        }
        const from = this._origins.get(w) ?? null;
        this._origins.delete(w);
        log(`window ${windowId(w)}: pin ${before || 'none'} -> ${mode || 'none'}`);
        if (mode) {
            this._pins.set(w, mode);
            if (mode === 'detached') {
                const i = this._tiles.indexOf(w);
                if (i >= 0) {
                    this._origins.set(w, this._slotOf(w));
                    this._locked.delete(w);
                    this._tiles.splice(i, 1);
                    this._forgetFresh(w);
                    this._tileJobs.delete(w);
                }
            }
            this._retile();
            this._queueItemsChanged();
            return;
        }
        // Unpinned: back on the dashboard, or, while it is closed, back on the desktop (and
        // on the dashboard again next time it opens).
        this._pins.delete(w);
        if (!this._tiles.includes(w)) {
            if (this._dash.viewClosed) {
                if (!this._lastShown.includes(windowId(w)))
                    this._lastShown.push(windowId(w));
                this._restoreFromMonitor(w);
            } else if (from !== null) {
                const {main, sides} = this._rowWithout(w);
                this._setRow(dropInRow(main, sides, w, null, from));
            } else {
                this._addTile(w);
            }
        }
        if (this._dash.viewClosed && this._pins.size === 0) {
            this._closeDashboard(true);
            return;
        }
        this._retile();
        this._queueItemsChanged();
    }

    // A window leaving the monitor altogether: back to its desktop place.
    _restoreFromMonitor(w, {closingDashboard = false, forClose = false} = {}) {
        if (this._restoring.has(w))
            return;
        if (global.display.focus_window === w || this._held.size > 0) {
            this._cancelTyping();
            this._releaseHeld();
        }
        if (!closingDashboard)
            this._sizes.delete(w);
        const wid = windowId(w);
        this._untrackWindow(wid);
        this._pendingCorrections.delete(w);
        this._corrections.delete(w);
        const saved = this._saved.get(wid);
        this._saved.delete(wid);
        const restores = this._dash?.restores;
        const restore = this._restoreWindow(w, saved, forClose)
            .catch(e => logError(e, `[underworld] restoring window ${wid}`))
            .finally(() => {
                restores?.delete(restore);
                if (restores && this._dash?.restores === restores)
                    this._queueLayout(true);
            });
        restores?.add(restore);
        return restore;
    }

    // Pinned windows that are not tiles, in pin order.
    _shelfWindows() {
        return [...this._pins.keys()].filter(w => !this._tiles.includes(w));
    }

    async _displayState() {
        const state = await Gio.DBus.session.call(DISPLAY_CONFIG, DISPLAY_CONFIG_PATH, DISPLAY_CONFIG,
            'GetCurrentState', null, null, Gio.DBusCallFlags.NONE, -1, null);
        return parseState(state.recursiveUnpack());
    }

    _applyDisplayConfig(serial, configs) {
        return Gio.DBus.session.call(DISPLAY_CONFIG, DISPLAY_CONFIG_PATH, DISPLAY_CONFIG, 'ApplyMonitorsConfig',
            new GLib.Variant('(uua(iiduba(ssa{sv}))a{sv})', [serial, APPLY_TEMPORARY, configs, {}]),
            null, Gio.DBusCallFlags.NONE, -1, null);
    }

    // Give the dashboard monitor its scale and a place beside the other monitors,
    // and keep those exactly as they were before it appeared: Mutter has no stored layout
    // for the set of monitors that includes it, so it lays them all out afresh (rotation,
    // positions and primary lost). One temporary ApplyMonitorsConfig, nothing saved.
    async _ensureLayout(requested = null) {
        const dash = this._dash;
        if (!dash?.connector)
            return;
        if (dash.layoutTask) {
            dash.layoutAgain = true;
            return dash.layoutTask;
        }
        dash.layoutTask = (async () => {
            do {
                dash.layoutAgain = false;
                await this._layoutOnce(dash, requested);
                requested = null;
            } while (dash.layoutAgain && this._dash === dash);
        })();
        try {
            await dash.layoutTask;
        } finally {
            dash.layoutTask = null;
        }
    }

    async _layoutOnce(dash, requested, retry = true) {
        const state = await this._displayState();
        if (this._dash !== dash)
            return;
        const ours = state.logical.find(lm => lm.connectors.includes(dash.connector));
        if (!ours) {
            if (requested !== null)
                throw new Error('dashboard monitor went away');
            return;
        }
        dash.scales = dashboardScales(state, dash.connector);
        if (requested !== null && !dash.scales.some(s => Math.abs(s - requested) <= 0.00001))
            throw new Error('scale unavailable for this monitor mode');
        const wanted = requested ?? dash.preferredScale;
        const scale = dash.scales.length
            ? dash.scales.reduce((a, b) => Math.abs(b - wanted) < Math.abs(a - wanted) ? b : a)
            : ours.scale;
        // The dashboard monitor still sits where we put it, so a different layout of the
        // others is the user's own change (Settings): keep that from now on.
        const placed = dash.placed;
        if (requested !== null || (placed && ours.x === placed.x && ours.y === placed.y && Math.abs(ours.scale - placed.scale) < 0.001))
            dash.layout = snapshotLayout(state, [dash.connector]);
        const plan = planLayout(dash.layout, state, dash.connector, scale);
        if (!plan)
            return;
        if (plan.stale && dash.layout)
            log('monitors changed since the dashboard opened; keeping their current layout');
        dash.layout = plan.snapshot;
        const shelfSizes = new Map();
        if (dash.scale !== scale) {
            for (const w of this._shelfWindows()) {
                if (!this._sizes.has(w) && w.allows_resize())
                    shelfSizes.set(w, rectOf(w));
            }
        }
        if (plan.needsApply) {
            try {
                await this._applyDisplayConfig(state.serial, plan.configs);
            } catch (e) {
                if (retry && this._dash === dash)
                    return this._layoutOnce(dash, requested, false);
                throw e;
            }
            if (this._dash !== dash)
                return;
        }
        dash.placed = plan.virtualRect;
        if (requested !== null)
            dash.preferredScale = scale;
        if (dash.scale !== scale) {
            // Convert logical requests once, only after Mutter accepts the scale.
            for (const [w, size] of shelfSizes) {
                if (this._pins.has(w) && !this._sizes.has(w))
                    this._sizes.set(w, size);
            }
            for (const [w, size] of this._sizes) {
                // Retain the original pixel dimensions across repeated rounding.
                const pixels = size.pixels ?? [size.width * dash.scale, size.height * dash.scale];
                this._sizes.set(w, {pixels, width: Math.max(1, Math.round(pixels[0] / scale)),
                    height: Math.max(1, Math.round(pixels[1] / scale))});
            }
            dash.scale = scale;
            dash.gap = Math.round(2 * TILE_GAP / scale);
            for (const w of this._tiles)
                this._markFresh(w);
            if (!dash.rescaling)
                this._retile();
        }
        this._queueLayout(true);
    }

    // Once the dashboard monitor is gone, Mutter goes back to its stored layout for the
    // remaining monitors. If that is not the layout from before (it was never saved, say),
    // put the snapshot back.
    async _restoreLayoutAfter(dash) {
        if (!dash.layout || !dash.connector || !this._enabled)
            return;
        const token = {};
        this._layoutRestore = token;
        const current = () => this._enabled && this._layoutRestore === token && !this._dash;
        try {
            for (let i = 0; i < LAYOUT_RESTORE_TRIES; i++) {
                await new Promise(resolve => {
                    const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, LAYOUT_RESTORE_POLL_MS, () => {
                        this._timeouts.delete(id);
                        resolve();
                        return GLib.SOURCE_REMOVE;
                    });
                    this._timeouts.add(id);
                });
                if (!current())
                    return;
                const state = await this._displayState();
                if (!current())
                    return;
                if (state.monitors.some(m => m.connector === dash.connector))
                    continue;
                const configs = planRestore(dash.layout, state);
                if (configs) {
                    await this._applyDisplayConfig(state.serial, configs);
                    log('monitor layout from before the dashboard put back');
                }
                return;
            }
        } catch (e) {
            logError(e, '[underworld] restoring the monitor layout');
        }
    }

    // Paint the dashboard monitor solid black (no wallpaper). A covering actor in the
    // background group, rather than hiding the wallpaper, so the area is always repainted.
    _hideBackground() {
        const mon = this._dashMonitor();
        if (!mon)
            return;
        if (!this._blackout) {
            this._blackout = new Clutter.Actor({
                background_color: new Cogl.Color({red: 0, green: 0, blue: 0, alpha: 255}),
                reactive: false,
            });
            Main.layoutManager._backgroundGroup.add_child(this._blackout);
        }
        Main.layoutManager._backgroundGroup.set_child_above_sibling(this._blackout, null);
        this._blackout.set_position(mon.x, mon.y);
        this._blackout.set_size(mon.width, mon.height);
        this._blackout.show();
    }

    _removeBlackout() {
        this._blackout?.destroy();
        this._blackout = null;
    }

    // ----------------------------------------------------------------- items

    _appIcon(app) {
        try {
            return app.get_icon()?.to_string() ?? '';
        } catch {
            return '';
        }
    }

    _items() {
        const appSys = Shell.AppSystem.get_default();
        const favs = AppFavorites.getAppFavorites().getFavorites();
        const running = new Set(appSys.get_running());
        const apps = [...favs];
        for (const app of running) {
            if (!apps.includes(app))
                apps.push(app);
        }
        const items = [];
        for (const app of apps) {
            const wins = app.get_windows().filter(isEligible)
                .sort((a, b) => a.get_stable_sequence() - b.get_stable_sequence());
            const base = {
                app_id: app.get_id() ?? '',
                name: app.get_name() ?? '',
                icon: this._appIcon(app),
                favorite: favs.includes(app),
            };
            if (wins.length === 0) {
                items.push({...base, id: `app:${base.app_id}`, kind: 'app', title: '', running: running.has(app),
                    shown: false, pending: this._pendingApps.has(base.app_id)});
            } else {
                for (const w of wins) {
                    items.push({...base, id: `win:${windowId(w)}`, kind: 'window', title: w.get_title() ?? '',
                        running: true, shown: this._tiles.includes(w), pending: false});
                }
            }
        }
        return items;
    }

    _activateItem(itemId, job = 0) {
        this._noteVrInput(true);
        // GNOME unmaps every window while the overview is open: VR would only get the icon.
        this._leaveOverview();
        if (itemId.startsWith('app:')) {
            const appId = itemId.slice(4);
            const app = Shell.AppSystem.get_default().lookup_app(appId);
            if (!app)
                throw new Error(`unknown app ${appId}`);
            // Its first window should go straight to the dashboard.
            this._pendingApps.set(appId, {expiry: GLib.get_monotonic_time() + 30 * GLib.USEC_PER_SEC, job});
            activationStage(job, 'app_launch_requested');
            app.open_new_window(-1);
            this._queueItemsChanged();
            return;
        }
        if (itemId.startsWith('win:')) {
            const w = allWindows().find(win => windowId(win) === itemId.slice(4));
            if (!w)
                throw new Error(`unknown window ${itemId}`);
            if (this._locked.has(w)) {
                // A locked window stays in its side slot: the launcher only focuses it.
                w.activate(global.get_current_time());
            } else if (this._tiles.includes(w)) {
                if (this._layout().blocked?.includes(itemId)) {
                    activationStage(job, 'blocked_tile_retried');
                    this._corrections.delete(w);
                    this._retile();
                    if (w.get_monitor() === this._dashMonitorIndex())
                        w.activate(global.get_current_time());
                    return;
                }
                activationStage(job, 'tile_hide_requested');
                this._hideWindow(w, true);
            } else {
                this._showWindow(w, true, job);
            }
            return;
        }
        throw new Error(`bad item id ${itemId}`);
    }

    _skipMapEffect(w) {
        const idx = this._dashMonitorIndex();
        if (idx >= 0 && w.get_monitor() === idx)
            return true;
        if (!this._dash || this._dash.viewClosed || !isEligible(w))
            return false;
        const appId = Shell.WindowTracker.get_default().get_window_app(w)?.get_id();
        return (!this._dash.hidden && this._opensInVr(w)) || this._pendingApps.get(appId)?.expiry > GLib.get_monotonic_time();
    }

    _onWindowCreated(w) {
        this._keepDragSurfaceAside(w);
        // Menus, popovers and dialogs on the dashboard become their own panels in VR, so the
        // layout must follow them too.
        if (this._dash) {
            // Now, before the new window takes the focus or the user moves on.
            this._openedFrom.set(w, this._inputOrigin());
            const sigs = this._popupSignals ??= [];
            for (const signal of ['shown', 'position-changed', 'size-changed', 'unmanaged'])
                sigs.push([w, w.connect(signal, () => this._queueLayout())]);
            this._queueLayout();
        }
        const ready = () => {
            if (!isEligible(w)) {
                this._forgetFirstShow(w);
                return;
            }
            if (!this._noteNatural(w))
                return;
            this._forgetFirstShow(w);
            this._watchGeometry(w);
            const app = Shell.WindowTracker.get_default().get_window_app(w);
            const appId = app?.get_id();
            const pending = appId ? this._pendingApps.get(appId) : undefined;
            const viewOpen = this._dash && !this._dash.viewClosed && !this._dash.hidden;
            if (pending) {
                this._pendingApps.delete(appId);
                // A launch requested from the dock may finish after the user hides it.
                if (pending.expiry > GLib.get_monotonic_time() && this._dash && !this._dash.viewClosed) {
                    activationStage(pending.job, 'app_initial_geometry');
                    this._showWindow(w, true, pending.job);
                    return;
                }
            }
            // A launch from VR's dock (above) takes the main slot. A window opened from inside VR
            // joins on the right without evicting the current app; others stay on the desktop.
            if (viewOpen && this._opensInVr(w)) {
                this._showWindow(w, true, 0, true);
                return;
            }
            const idx = this._dashMonitorIndex();
            if (idx >= 0 && w.get_monitor() === idx && !this._tiles.includes(w) && !this._pins.has(w)) {
                this._restoreFromMonitor(w);
                return;
            }
            this._queueItemsChanged();
        };
        const actor = w.get_compositor_private();
        const signals = [
            [w, w.connect('shown', ready)],
            [w, w.connect('unmanaging', () => this._forgetFirstShow(w))],
        ];
        if (actor)
            signals.push([actor, actor.connect('first-frame', ready)]);
        this._pendingShows.set(w, signals);
    }

    _forgetFirstShow(w) {
        for (const [obj, id] of this._pendingShows.get(w) ?? [])
            obj.disconnect(id);
        this._pendingShows.delete(w);
    }

    _noteNatural(w) {
        const wid = windowId(w);
        if (this._natural.has(wid))
            return true;
        const {width, height} = rectOf(w);
        const monitor = w.get_monitor();
        if (width <= 0 || height <= 0 || monitor < 0)
            return false;
        const onDash = monitor === this._dashMonitorIndex();
        const area = onDash ? w.get_work_area_for_monitor(monitor) : null;
        this._natural.set(wid, {width, height, workWidth: area?.width, workHeight: area?.height});
        if (onDash)
            log(`first dashboard size for ${wid}: ${width}x${height} in ${area.width}x${area.height} work area`);
        return true;
    }

    // ------------------------------------------------------- show / hide / tile

    // Keep each window's last normal size and place on the desktop, so it can be put back
    // exactly, including the size a maximized window returns to when un-maximized.
    _watchGeometry(w) {
        const wid = windowId(w);
        if (this._geomSignals.has(wid))
            return;
        const note = () => {
            if (this._restoring.has(w) && this._dash)
                this._queueLayout(true);
            this._noteDesktopRect(w);
        };
        this._geomSignals.set(wid, [
            [w, w.connect('size-changed', note)],
            [w, w.connect('position-changed', note)],
            [w, w.connect('unmanaged', () => {
                this._unwatchGeometry(wid);
                this._desktopRects.delete(wid);
                this._natural.delete(wid);
                this._sizes.delete(w);
            })],
        ]);
        note();
    }

    _unwatchGeometry(wid) {
        for (const [obj, id] of this._geomSignals.get(wid) ?? []) {
            try {
                obj.disconnect(id);
            } catch {}
        }
        this._geomSignals.delete(wid);
    }

    _noteDesktopRect(w) {
        const wid = windowId(w);
        if (this._saved.has(wid) || this._restoring.has(w) || w.minimized || w.is_fullscreen() ||
            w.get_maximize_flags() !== 0)
            return;
        const monitor = w.get_monitor();
        if (monitor < 0 || monitor === this._dashMonitorIndex())
            return;
        const rect = rectOf(w);
        const area = w.get_work_area_for_monitor(monitor);
        if (fitsDesktopSize(rect, area)) {
            this._desktopRects.set(wid, {rect, area,
                connector: this._monitorConnector(monitor)});
        }
    }

    _trackWindow(w) {
        const wid = windowId(w);
        if (this._windowSignals.has(wid))
            return;
        const sigs = [];
        sigs.push([w, w.connect('unmanaged', () => this._onWindowGone(w))]);
        const changed = () => {
            this._queueLayout(true);
            if (!w.minimized)
                this._queueCorrection(w);
        };
        sigs.push([w, w.connect('size-changed', changed)]);
        sigs.push([w, w.connect('position-changed', changed)]);
        const actor = w.get_compositor_private();
        if (actor) {
            sigs.push([actor, actor.connect('notify::mapped', () => this._queueLayout(true))]);
        }
        sigs.push([w, w.connect('notify::minimized', () => {
            if (!w.minimized || !this._saved.has(wid))
                return;
            skipVisibilityEffect(w, 'minimize');
            this._returnWindow(w);
        })]);
        sigs.push([w, w.connect('notify::title', () => this._queueItemsChanged())]);
        this._windowSignals.set(wid, sigs);
    }

    _untrackWindow(wid) {
        for (const [obj, id] of this._windowSignals.get(wid) ?? []) {
            try {
                obj.disconnect(id);
            } catch {}
        }
        this._windowSignals.delete(wid);
    }

    _onWindowGone(w) {
        const wid = windowId(w);
        this._untrackWindow(wid);
        this._saved.delete(wid);
        this._sizes.delete(w);
        this._forgetStuck(w);
        this._forgetFresh(w);
        this._tileJobs.delete(w);
        this._pendingCorrections.delete(w);
        this._corrections.delete(w);
        const pinned = this._pins.delete(w);
        this._locked.delete(w);
        const i = this._tiles.indexOf(w);
        if (i >= 0)
            this._tiles.splice(i, 1);
        if (pinned && this._dash?.viewClosed && this._pins.size === 0)
            this._closeDashboard(true);
        else if (i >= 0 || pinned)
            this._retile();
        this._queueItemsChanged();
    }

    // FEATURES 2.12: a shown window becomes the main window (first in the row) and the
    // previous main window goes back to the desktop; `lock` adds it as a new side slot at the
    // right end instead. Locked windows are never touched by switching.
    _addTile(w, lock = false) {
        if (lock) {
            this._locked.add(w);
            this._tiles.push(w);
            return;
        }
        const old = this._mainWindow();
        if (old && old !== w)
            this._hideWindow(old, false);
        this._tiles.unshift(w);
    }

    _mainWindow() {
        return this._tiles.find(t => !this._locked.has(t)) ?? null;
    }

    // `slot` -1: lock the main window (or a detached one) into a new side slot at the right
    // end. `slot` 0: make a locked (or detached) window the main one; a locked window swaps
    // places with the current main window. `slot` n >= 1: put it in the place of the n-th
    // locked window, which goes back to the desktop.
    _lockWindow(id, slot) {
        if (!this._dash)
            throw new Error('dashboard is not open');
        const w = this._shownWindow(id);
        if (!w)
            throw new Error(`unknown window ${id}`);
        if (slot < -1)
            throw new Error(`bad slot ${slot}`);
        const tile = this._tiles.includes(w);
        if (!tile && this._pins.get(w) !== 'detached')
            throw new Error(`window ${id} is not on the dashboard`);
        if (tile && slot <= 0 && (slot === -1) === this._locked.has(w))
            return;
        const {main, sides} = this._rowWithout(w);
        if (slot > sides.length)
            throw new Error(`no window in side slot ${slot}`);
        const from = tile ? this._slotOf(w) : this._origins.get(w) ?? null;
        log(`window ${windowId(w)}: to slot ${slot} from ${from ?? 'mid-air'}`);
        this._showWindow(w, false, 0, true); // does nothing for a tile
        if (this._tiles.includes(w))
            this._setRow(dropInRow(main, sides, w, slot, from));
        this._retile();
        this._queueItemsChanged();
    }

    // The slot of a tile: 0 = main, n = the n-th side slot.
    _slotOf(w) {
        return this._locked.has(w) ? this._tiles.filter(t => this._locked.has(t)).indexOf(w) + 1 : 0;
    }

    _rowWithout(w) {
        const main = this._mainWindow();
        return {main: main === w ? null : main, sides: this._tiles.filter(t => t !== w && this._locked.has(t))};
    }

    _setRow({main, sides}) {
        this._tiles = main ? [main, ...sides] : [...sides];
        this._locked = new Set(sides);
    }

    _showWindow(w, retile, job = 0, lock = false) {
        if (!this._dash || this._tiles.includes(w) || this._closingWindows.has(w))
            return;
        // Shown on the dashboard again (e.g. from the launcher): no longer floating free.
        if (this._pins.get(w) === 'detached')
            this._pins.delete(w);
        this._origins.delete(w);
        const wid = windowId(w);
        if (!this._saved.has(wid)) {
            const returning = this._restoring.get(w);
            returning?.stopWaiting?.();
            this._restoring.delete(w);
            const monitor = w.get_monitor();
            const desktop = this._desktopRects.get(wid);
            const maximizeFlags = w.get_maximize_flags();
            const fullscreen = w.is_fullscreen();
            if (returning) {
                this._saved.set(wid, returning.target);
            } else if (monitor >= 0 && monitor !== this._dashMonitorIndex()) {
                const area = w.get_work_area_for_monitor(monitor);
                let rect = rectOf(w);
                const connector = this._monitorConnector(monitor);
                if (maximizeFlags || fullscreen || w.minimized || !fitsDesktopSize(rect, area)) {
                    const cached = desktop && desktop.connector === connector ? desktop : null;
                    rect = cached?.rect;
                    if (rect && (cached.area.x !== area.x || cached.area.y !== area.y)) {
                        rect = {...rect, x: rect.x + area.x - cached.area.x,
                            y: rect.y + area.y - cached.area.y};
                    }
                }
                this._saved.set(wid, {
                    connector, area, rect,
                    maximizeFlags, fullscreen, minimized: w.minimized,
                });
            } else if (desktop) {
                this._saved.set(wid, {...desktop, maximizeFlags, fullscreen, minimized: w.minimized});
            } else {
                this._noteNatural(w);
                this._saved.set(wid, null);
            }
            // Its size now may be the client's reaction to the new display scale.
            const kept = this._dash.x11Rects?.get(w);
            const saved = this._saved.get(wid);
            if (kept && saved && !returning)
                this._saved.set(wid, {...saved, rect: kept});
        }
        this._watchGeometry(w);
        this._trackWindow(w);
        const before = this._row();
        this._markFresh(w);
        if (job)
            this._tileJobs.set(w, job);
        this._addTile(w, lock);
        // Its menus and dialogs, and the pointer, need it on top.
        w.raise();
        const {width, height} = this._row();
        if (width !== before.width || height !== before.height) {
            this._dash.resizeTrace = job ? {job, width, height} : null;
            activationStage(job, 'monitor_resize_requested');
        }
        if (retile) {
            this._retile();
            activationStage(job, 'initial_tile_rects_requested');
            // Publish the offer in the same turn as the configure requests.
            // The stream and the clients then settle independently.
            this._queueLayout(true);
        }
        this._queueItemsChanged();
    }

    _hideWindow(w, retile, options) {
        this._forgetStuck(w);
        this._forgetFresh(w);
        this._tileJobs.delete(w);
        this._pendingCorrections.delete(w);
        this._corrections.delete(w);
        this._locked.delete(w);
        const i = this._tiles.indexOf(w);
        if (i >= 0)
            this._tiles.splice(i, 1);
        // A pin that remains in VR moves to the shelf. It returns to the desktop
        // when the view is closed and it is unpinned, or when the stream stops.
        const restore = this._pins.has(w) ? null : this._restoreFromMonitor(w, options);
        if (retile)
            this._retile();
        this._queueItemsChanged();
        return restore;
    }

    _monitorConnector(index) {
        const mm = global.backend.get_monitor_manager();
        return (mm.get_logical_monitors() ?? []).find(m => m.get_number() === index)
            ?.get_monitors()[0]?.get_connector() ?? null;
    }

    _desktopPlacement(w, saved) {
        const wid = windowId(w);
        const mm = global.backend.get_monitor_manager();
        const dashIdx = this._dashMonitorIndex();
        const monitors = Main.layoutManager.monitors;
        const valid = i => i >= 0 && i < monitors.length && i !== dashIdx;
        const original = saved?.connector ? mm.get_monitor_for_connector(saved.connector) : -1;
        const sameMonitor = valid(original);
        const primary = Main.layoutManager.primaryIndex;
        const fallback = valid(primary) ? primary : monitors.find(m => valid(m.index))?.index;
        const monitor = sameMonitor ? original : fallback;
        if (monitor === undefined)
            return null;

        const area = w.get_work_area_for_monitor(monitor);
        if (area.width <= 0 || area.height <= 0)
            return null;
        // Only a desktop snapshot establishes the user's desktop state. A first
        // frame on the virtual output may already be constrained or maximized.
        const fullscreen = saved?.fullscreen ?? false;
        const maximizeFlags = saved?.maximizeFlags ?? 0;
        const rect = desktopRestoreRect(saved?.rect, sameMonitor ? saved.area : null, area, this._natural.get(wid));
        const reason = fitsDesktopSize(saved?.rect, area) ? 'remembered desktop rectangle' : 'desktop fallback';
        return {monitor, connector: this._monitorConnector(monitor), area, rect, reason,
            maximizeFlags, fullscreen, minimized: Boolean(saved?.minimized || w.minimized)};
    }

    async _restoreWindow(w, saved, forClose) {
        const wid = windowId(w);
        const target = this._desktopPlacement(w, saved);
        if (!target) {
            log(`could not restore ${wid}: no desktop work area`);
            return;
        }
        const {monitor, rect, maximizeFlags, fullscreen, minimized, reason} = target;
        const before = rectOf(w);
        const state = forClose ? ', before close' :
            `${maximizeFlags ? ', maximize' : ''}${fullscreen ? ', fullscreen' : ''}${minimized ? ', minimize' : ''}`;
        log(`restoring ${wid}: ${before.width}x${before.height} -> ${rect.width}x${rect.height} ` +
            `on monitor ${monitor} (${reason}${state})`);

        const job = {target};
        this._dash?.returned.set(w, rect);
        const dashboardConnector = this._dash?.connector;
        this._restoring.set(w, job);
        const active = () => this._restoring.get(w) === job && !job.unmanaging && w.get_monitor() >= 0;
        const rectMatches = () => {
            const now = rectOf(w);
            return w.get_monitor() === monitor && now.x === rect.x && now.y === rect.y &&
                Math.abs(now.width - rect.width) <= TILE_SIZE_TOLERANCE &&
                Math.abs(now.height - rect.height) <= TILE_SIZE_TOLERANCE;
        };
        const applyRect = () => withoutWindowEffect(w, () => {
            if (w.allows_resize())
                w.move_resize_frame(false, rect.x, rect.y, rect.width, rect.height);
            else
                w.move_frame(false, rect.x, rect.y);
        });
        try {
            if (w.is_fullscreen())
                withoutWindowEffect(w, () => w.unmake_fullscreen());
            if (w.get_maximize_flags())
                withoutWindowEffect(w, () => w.unmaximize());
            if (w.get_monitor() !== monitor)
                withoutWindowEffect(w, () => w.move_to_monitor(monitor));
            if (!rectMatches())
                applyRect();
            if (w.allows_resize() && !rectMatches() && (!w.minimized || forClose)) {
                await this._waitForDesktopRect(w, job, rectMatches);
                if (!active())
                    return;
                // Let the desktop client settle after its first configure. Only
                // close requests or failed monitor moves need a second attempt.
                const onDashboard = dashboardConnector && this._monitorConnector(w.get_monitor()) === dashboardConnector;
                if (!rectMatches() && !w.is_fullscreen() && !w.get_maximize_flags() &&
                    (onDashboard || (forClose && w.get_monitor() === monitor))) {
                    if (w.get_monitor() !== monitor)
                        withoutWindowEffect(w, () => w.move_to_monitor(monitor));
                    applyRect();
                    await this._waitForDesktopRect(w, job, rectMatches);
                    if (!active())
                        return;
                }
            }
            if (forClose) {
                if (w.allows_resize() && !rectMatches())
                    log(`desktop rectangle for ${wid} did not settle before close request`);
                return;
            }
            if (w.get_monitor() === monitor && rectMatches()) {
                // Keep the normal rectangle even when the next transition
                // makes it impossible for the geometry watcher to record it.
                this._desktopRects.set(wid, {rect, area: target.area, connector: target.connector});
            }
            if ((maximizeFlags || fullscreen) && w.get_monitor() === monitor && !w.is_fullscreen() &&
                !w.get_maximize_flags()) {
                // Mutter captures the underlying normal size when applying these states.
                if (maximizeFlags && w.can_maximize())
                    withoutWindowEffect(w, () => w.set_maximize_flags(maximizeFlags));
                if (fullscreen)
                    withoutWindowEffect(w, () => w.make_fullscreen());
            }
            if (minimized && !w.minimized && w.can_minimize()) {
                skipVisibilityEffect(w, 'minimize');
                w.minimize();
            }
            if (w.minimized && w.allows_resize() && !rectMatches() && !maximizeFlags && !fullscreen) {
                // Some minimized clients defer resizing until they become visible again.
                const stop = () => {
                    w.disconnect(shown);
                    w.disconnect(gone);
                    this._restoring.delete(w);
                };
                const shown = w.connect('shown', () => {
                    stop();
                    // The virtual output may have gone away and renumbered the monitors.
                    const current = this._desktopPlacement(w, target);
                    if (current && w.get_monitor() === current.monitor && !w.get_maximize_flags() && !w.is_fullscreen()) {
                        const r = current.rect;
                        withoutWindowEffect(w, () => w.move_resize_frame(false, r.x, r.y, r.width, r.height));
                    }
                });
                const gone = w.connect('unmanaging', stop);
                job.stopWaiting = stop;
            }
        } finally {
            if (this._restoring.get(w) === job && !job.stopWaiting) {
                this._restoring.delete(w);
                // Resume geometry tracking from the committed desktop rectangle.
                if (!job.unmanaging && this._geomSignals.has(wid) && rectMatches())
                    this._noteDesktopRect(w);
            }
        }
    }

    _waitForDesktopRect(w, job, rectMatches) {
        if (rectMatches())
            return Promise.resolve();
        return new Promise(resolve => {
            let timer = 0;
            const done = () => {
                w.disconnect(size);
                w.disconnect(position);
                w.disconnect(gone);
                if (timer)
                    GLib.source_remove(timer);
                job.stopWaiting = null;
                resolve();
            };
            const check = () => {
                if (rectMatches())
                    done();
            };
            const size = w.connect('size-changed', check);
            const position = w.connect('position-changed', check);
            const gone = w.connect('unmanaging', () => {
                job.unmanaging = true;
                done();
            });
            timer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, RESTORE_SETTLE_MS, () => {
                timer = 0;
                done();
                return GLib.SOURCE_REMOVE;
            });
            job.stopWaiting = done;
        });
    }

    // Compute the row from the original dashboard resolution. Feeding the
    // negotiated monitor size back into this calculation causes resize loops.
    // Capture order is independent of the VR positions.
    _row() {
        const {width, height, scale} = this._dash;
        const g = this._dash.gap;
        const defaultW = Math.floor(width / scale) - 2 * g;
        const defaultH = Math.floor(height / scale) - 2 * g;
        const shelf = this._shelfWindows();
        const sizes = [...this._tiles, ...shelf].map(w => {
            const size = this._sizes.get(w) ?? {width: defaultW, height: defaultH};
            if (w.get_maximize_flags() || w.is_fullscreen())
                return size;
            return w.allows_resize() ? this._reachable(w, size) : rectOf(w);
        });
        const rects = sizes.map(size => ({x: g, y: g, width: size.width, height: size.height}));
        const rowHeight = this._dash.viewClosed ? 0 :
            Math.max(defaultH + 2 * g, ...rects.slice(0, this._tiles.length).map(r => r.height + 2 * g));
        const pixels = size => ({width: (size.width + 2 * g) * scale, height: (size.height + 2 * g) * scale});
        const most = this._largestSize();
        const monitor = monitorSize({width, height}, this._dash.monitorSize, rects.map(pixels), pixels(most), DASH_MAX_PX);
        this._dash.monitorSize = monitor;
        return {shelf, rects, rowHeight, ...monitor};
    }

    // Where windows go on the monitor: all in the same place, on top of each other.
    _placements(mon, row = this._row()) {
        const windows = [...this._tiles, ...row.shelf];
        return row.rects.map((r, i) => [windows[i], {...r, x: mon.x + r.x, y: mon.y + r.y}]);
    }

    _placeWindow(w, r, idx) {
        if (!this._saved.has(windowId(w)))
            return;
        try {
            if (w.minimized) {
                skipVisibilityEffect(w, 'unminimize');
                withoutWindowEffect(w, () => w.unminimize());
            }
            if (w.is_fullscreen())
                withoutWindowEffect(w, () => w.unmake_fullscreen());
            if (w.get_maximize_flags())
                withoutWindowEffect(w, () => w.unmaximize());
            if (w.get_monitor() !== idx)
                withoutWindowEffect(w, () => w.move_to_monitor(idx));
            if (this._atPlacement(w, r))
                return;
            if (w.allows_resize())
                withoutWindowEffect(w, () => w.move_resize_frame(false, r.x, r.y, r.width, r.height));
            else
                withoutWindowEffect(w, () => w.move_frame(false, r.x, r.y));
        } catch (e) {
            logError(e, '[underworld] tiling');
        }
    }

    _retile() {
        const dash = this._dash;
        if (!dash || dash.rescaling)
            return;
        const mon = this._dashMonitor();
        const idx = this._dashMonitorIndex();
        if (!mon) {
            this._queueLayout();
            return;
        }
        for (const [w, r] of this._placements(mon)) {
            if (fitsMonitor(r, mon))
                this._placeWindow(w, r, idx);
        }
        // Apply again while the move settles: unmaximize, monitor moves and slow clients
        // (Electron apps especially) don't always take the first request.
        this._cancelSettle();
        for (const ms of SETTLE_RETRY_MS) {
            const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
                this._settleSources.delete(id);
                if (this._dash === dash)
                    this._reapplyPlacements(ms === SETTLE_RETRY_MS.at(-1));
                return GLib.SOURCE_REMOVE;
            });
            this._settleSources.add(id);
        }
        this._queueLayout(true);
    }

    _cancelSettle() {
        for (const id of this._settleSources)
            GLib.source_remove(id);
        this._settleSources.clear();
    }

    // Requests the tile rect again for every window not at it; `last`: log what never got there.
    _reapplyPlacements(last) {
        if (this._dash?.rescaling)
            return;
        const mon = this._dashMonitor();
        if (!mon)
            return;
        const idx = this._dashMonitorIndex();
        for (const [w, r] of this._placements(mon)) {
            if (w.minimized || !fitsMonitor(r, mon))
                continue;
            if (w.get_monitor() === idx && !w.get_maximize_flags() && !w.is_fullscreen() && this._atPlacement(w, r))
                continue;
            if (last) {
                const fr = rectOf(w);
                log(`window ${windowId(w)} is ${fr.width}x${fr.height}+${fr.x}+${fr.y}, tile asks ` +
                    `${r.width}x${r.height}+${r.x}+${r.y}`);
            }
            this._placeWindow(w, r, idx);
        }
        this._queueLayout(true);
    }

    // Where window `w` goes on the dashboard monitor, or null.
    _placementOf(w) {
        const mon = this._dashMonitor();
        return mon ? this._placements(mon).find(([t, r]) => t === w && fitsMonitor(r, mon))?.[1] ?? null : null;
    }

    // The rect Mutter can actually give `w` for placement `r` (its min / max size win).
    _reachable(w, r) {
        const [, minW, minH] = w.get_min_size?.() ?? [false, 0, 0];
        const [, maxW, maxH] = w.get_max_size?.() ?? [false, 0, 0];
        const fit = (v, min, max) => Math.max(min || 0, max > 0 ? Math.min(v, max) : v);
        return {x: r.x, y: r.y, width: fit(r.width, minW, maxW), height: fit(r.height, minH, maxH)};
    }

    _atPlacement(w, r = this._placementOf(w)) {
        if (!r)
            return true;
        const fr = rectOf(w);
        if (!w.allows_resize())
            return fr.x === r.x && fr.y === r.y;
        const want = this._reachable(w, r);
        return fr.x === want.x && fr.y === want.y &&
            Math.abs(fr.width - want.width) <= TILE_SIZE_TOLERANCE &&
            Math.abs(fr.height - want.height) <= TILE_SIZE_TOLERANCE;
    }

    // A configure can report both position and size before the final frame.
    // Check once at idle and charge only actual adjustments to the retry budget.
    _queueCorrection(w) {
        this._pendingCorrections.add(w);
        if (this._retileIdle)
            return;
        this._retileIdle = GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {
            this._retileIdle = 0;
            const pending = this._pendingCorrections;
            this._pendingCorrections = new Set();
            const mon = this._dashMonitor();
            if (!mon || this._dash.rescaling)
                return GLib.SOURCE_REMOVE;
            const idx = this._dashMonitorIndex();
            const now = GLib.get_monotonic_time();
            for (const [win, rect] of this._placements(mon)) {
                if (!pending.has(win) || win.minimized || !fitsMonitor(rect, mon))
                    continue;
                if (!win.get_maximize_flags() && !win.is_fullscreen() &&
                    win.get_monitor() === idx && this._atPlacement(win, rect))
                    continue;
                let budget = this._corrections.get(win);
                if (!budget || (now - budget.since > CORRECTION_WINDOW_MS * 1000 && now >= budget.until)) {
                    // A window that used up its budget last time is still disagreeing: wait twice
                    // as long before trying again (up to ~48 s) instead of nudging it every 3 s.
                    const level = budget?.count >= CORRECTION_BUDGET ? Math.min(budget.level + 1, 4) : 0;
                    budget = {since: now, count: 0, level, until: 0};
                    this._corrections.set(win, budget);
                }
                if (budget.count < CORRECTION_BUDGET) {
                    budget.count++;
                    if (budget.count === CORRECTION_BUDGET) {
                        budget.until = now + (CORRECTION_WINDOW_MS << budget.level) * 1000;
                        if (budget.level > 0)
                            log(`window ${windowId(win)} keeps ignoring its tile; backing off ${(CORRECTION_WINDOW_MS << budget.level) / 1000} s`);
                    }
                    this._placeWindow(win, rect, idx);
                }
            }
            return GLib.SOURCE_REMOVE;
        });
    }

    // ---- X11 windows on the desktop

    // All X11 clients share one display scale, which Mutter takes from the monitor with the
    // highest scale. The dashboard monitor (250%) changes it for the whole desktop when it
    // comes and goes, and clients then resize themselves, even those never shown in VR.
    _x11Rects() {
        return new Map(allWindows()
            .filter(w => w.get_client_type() === Meta.WindowClientType.X11 && isEligible(w) && w.allows_resize() &&
                w.get_monitor() >= 0 && w.get_monitor() !== this._dashMonitorIndex() &&
                !w.is_fullscreen() && !w.get_maximize_flags())
            .map(w => [w, rectOf(w)]));
    }

    // Puts windows a scale change resized back to `rects`, for as long as clients take to react.
    _keepX11Rects(rects, token = {}, settled = null) {
        this._x11Keep = token;
        for (const ms of X11_KEEP_MS) {
            const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
                this._timeouts.delete(id);
                if (this._x11Keep === token) {
                    const alive = new Set(allWindows());
                    for (const [w, rect] of rects) {
                        if (!alive.has(w))
                            continue;
                        this._keepX11Rect(w, rect);
                        if (w.minimized && ms === X11_KEEP_MS.at(-1))
                            this._keepX11RectOnceShown(w, rect, token);
                    }
                }
                if (ms === X11_KEEP_MS.at(-1))
                    settled?.();
                return GLib.SOURCE_REMOVE;
            });
            this._timeouts.add(id);
        }
    }

    // A minimised client only reacts to the scale once it is visible again.
    _keepX11RectOnceShown(w, rect, token) {
        const stop = () => {
            w.disconnect(shown);
            w.disconnect(gone);
        };
        const gone = w.connect('unmanaging', stop);
        const shown = w.connect('shown', () => {
            stop();
            if (this._enabled && this._x11Keep === token)
                this._keepX11Rects(new Map([[w, rect]]), token);
        });
    }

    _keepX11Rect(w, rect) {
        // Shown in VR since, changed state, or being dragged by the user.
        if (this._saved.has(windowId(w)) || this._restoring.has(w) || w.minimized || w.is_fullscreen() ||
            w.get_maximize_flags() || (global.get_pointer()[2] & Clutter.ModifierType.BUTTON1_MASK))
            return;
        const now = rectOf(w);
        if (Math.abs(now.width - rect.width) <= TILE_SIZE_TOLERANCE &&
            Math.abs(now.height - rect.height) <= TILE_SIZE_TOLERANCE)
            return;
        log(`window ${windowId(w)} went from ${rect.width}x${rect.height} to ${now.width}x${now.height} ` +
            'with the display scale; putting it back');
        withoutWindowEffect(w, () => w.move_resize_frame(false, rect.x, rect.y, rect.width, rect.height));
    }

    // ---- windows VR can't show

    // Called with every layout: starts the clock of a window that became blocked and drops
    // those that are fine again.
    _watchStuck() {
        for (const [w, s] of this._stuck) {
            if (this._blockedBy.has(w))
                continue;
            if (s.attempts > 0) {
                const ms = Math.round((GLib.get_monotonic_time() - s.since) / 1000);
                log(`window ${windowId(w)} is back in VR after ${ms} ms (${s.attempts} attempts)`);
            }
            this._forgetStuck(w);
        }
        for (const w of this._blockedBy.keys()) {
            if (!this._stuck.has(w)) {
                const s = {since: GLib.get_monotonic_time(), attempts: 0, timer: 0};
                this._stuck.set(w, s);
                this._armStuck(w, s);
            }
        }
    }

    _armStuck(w, s) {
        s.timer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, STUCK_MS, () => {
            s.timer = 0;
            // The state may have changed without a signal: read it again first.
            this._emitLayout();
            if (this._stuck.get(w) === s) {
                this._recoverStuck(w, s);
            }
            return GLib.SOURCE_REMOVE;
        });
    }

    // Everything lowering and raising the window by hand would redo. The journal gets the
    // condition that failed (no titles).
    _recoverStuck(w, s) {
        const why = this._blockedBy.get(w);
        if (s.attempts >= STUCK_ATTEMPTS) {
            log(`window ${windowId(w)} still can't be shown in VR (${why}); giving up`);
            return;
        }
        s.attempts++;
        log(`window ${windowId(w)} can't be shown in VR (${why}); placing it again (${s.attempts}/${STUCK_ATTEMPTS})`);
        this._corrections.delete(w);
        this._lastLayoutJson = ''; // send the layout again, with the size asked of the monitor
        this._retile();
        this._streams.retry(w);
        this._armStuck(w, s);
    }

    _forgetStuck(w = null) {
        for (const key of w ? [w] : [...this._stuck.keys()]) {
            const s = this._stuck.get(key);
            if (s?.timer)
                GLib.source_remove(s.timer);
            this._stuck.delete(key);
        }
    }

    // ---- joining windows are kept out of VR until they reach their tile size

    _markFresh(w) {
        this._forgetFresh(w);
        const since = GLib.get_monotonic_time();
        const timer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, FRESH_HIDE_MS, () => {
            const f = this._fresh.get(w);
            if (f)
                f.timer = 0;
            this._queueLayout(true);
            return GLib.SOURCE_REMOVE;
        });
        this._fresh.set(w, {since, timer});
    }

    _forgetFresh(w) {
        const f = this._fresh.get(w);
        if (f?.timer)
            GLib.source_remove(f.timer);
        this._fresh.delete(w);
    }

    _intendedTileSizes({rects} = this._row()) {
        return new Map(this._tiles.map((w, i) => [w, rects[i]]));
    }

    _nearTileSize(w, want) {
        if (!want || !w.allows_resize())
            return true;
        const reachable = this._reachable(w, {...want, x: 0, y: 0});
        const fr = rectOf(w);
        return Math.abs(fr.width - reachable.width) <= TILE_SIZE_TOLERANCE &&
            Math.abs(fr.height - reachable.height) <= TILE_SIZE_TOLERANCE;
    }

    _freshReady(w, want) {
        const f = this._fresh.get(w);
        return !f || this._nearTileSize(w, want) ||
            GLib.get_monotonic_time() - f.since >= FRESH_HIDE_MS * 1000;
    }

    // Why VR can't show the window now, or null. Being covered, or unmapped by the overview, is
    // no reason: its stream goes on.
    _blockReason(w, mon, idx, want) {
        if (w.minimized)
            return 'minimised';
        if (w.get_monitor() !== idx)
            return 'on another monitor';
        if (w.is_fullscreen() || w.get_maximize_flags())
            return 'maximised or fullscreen';
        if (!this._freshReady(w, want))
            return 'not at its tile size';
        // Its stream starts only now: on the desktop it would have the wrong resolution.
        return this._streams.node(w, {width: mon.width, height: mon.height, scale: this._dash.scale}) ? null : 'no stream yet';
    }

    // Menus, popovers and dialogs of the windows VR shows: {w, parent, menu}.
    _popups() {
        const idx = this._dashMonitorIndex();
        const shown = w => this._tiles.includes(w) || this._pins.has(w);
        const found = [];
        for (const w of allWindows()) {
            // A pending top-level window is never an orphan menu.
            if (isEligible(w) || shown(w) || this._restoring.has(w) || w.get_monitor() !== idx || w.minimized)
                continue;
            let parent = w.get_transient_for();
            while (parent && !shown(parent))
                parent = parent.get_transient_for();
            // X11 menus don't name their window: the uppermost of the same process, else of all.
            if (!parent) {
                const all = [...new Set([...this._tiles, ...this._pins.keys()])];
                const same = all.filter(t => t.get_pid() === w.get_pid());
                parent = global.display.sort_windows_by_stacking(same.length ? same : all).at(-1);
            }
            if (parent)
                found.push({w, parent, menu: MENU_TYPES.has(w.get_window_type())});
        }
        return found;
    }

    _layout() {
        this._blockedBy.clear();
        this._streams.begin();
        const mon = this._dashMonitor();
        const out = {
            open: Boolean(this._dash),
            view_open: Boolean(this._dash) && !this._dash.viewClosed && !this._dash.hidden,
            ready: Boolean(mon),
            node_id: this._dash?.nodeId ?? 0,
            monitor: null,
            focused_id: null,
            tiles: [],
            popups: [],
            pinned: [],
            desired_width_px: 0,
            row_height: 0,
        };
        if (!mon)
            return out;
        const idx = this._dashMonitorIndex();
        const scale = this._dash.scale;
        const room = {width: mon.width, height: mon.height, scale};
        out.monitor = {connector: this._dash.connector, x: mon.x, y: mon.y, width: mon.width, height: mon.height,
            scale};
        const n = this._tiles.length;
        const row = this._row();
        out.ui_scales = this._dash.scales;
        out.tile_gap = this._dash.gap;
        out.base_logical = [this._dash.width / scale, this._dash.height / scale];
        out.desired_width_px = row.width;
        out.desired_height_px = row.height;
        const resize = this._dash.resizeTrace;
        if (resize?.width === row.width && resize.height === row.height)
            out.resize_activation_job = resize.job;
        out.row_height = Math.min(row.rowHeight, mon.height);
        const fw = global.display.focus_window;
        const isFocused = w => Boolean(fw) && w === fw;
        // Positions as VR knows them: on the monitor, plus the window's cell.
        const inCell = (w, r) => ({x: this._cellOf(w) * CELL + r.x - mon.x, y: r.y - mon.y,
            width: r.width, height: r.height});
        if (n === 0 && this._pins.size === 0)
            return out;

        // Keep a slot in the layout while a window can't be shown yet.
        const intended = this._intendedTileSizes(row);
        const slots = new Map();
        out.blocked = [];
        for (const [w, slot] of this._placements(mon, row)) {
            const id = `win:${windowId(w)}`;
            const why = this._blockReason(w, mon, idx, intended.get(w));
            if (why) {
                out.blocked.push(id);
                this._blockedBy.set(w, why);
            } else if (isFocused(w)) {
                out.focused_id = id;
            }
            slots.set(w, {id, focused: !why && isFocused(w),
                limits: w.allows_resize() ? this._resizeLimits(w) : null,
                title: w.get_title() ?? '', ...inCell(w, why ? slot : rectOf(w)),
                capture: why ? null : this._streams.capture(w)});
        }
        for (const [w, mode] of this._pins)
            out.pinned.push({...slots.get(w), mode, tile: this._tiles.includes(w),
                from: this._origins.get(w) ?? null});
        for (const w of this._tiles) {
            const job = this._tileJobs.get(w);
            out.tiles.push({...slots.get(w), locked: this._locked.has(w),
                ...(job && !out.blocked.includes(slots.get(w).id) ? {activation_job: job} : {})});
        }
        for (const {w, parent, menu} of this._popups()) {
            // Menus and tooltips are on top of everything while they are open, and too many and
            // short-lived for streams of their own (GNOME refuses those of X11 apps anyway):
            // they come from the monitor's stream. A dialog can be covered by another window.
            const r = rectOf(w);
            const own = !menu && !this._streams.refused(w);
            if (own && !this._streams.node(w, room))
                continue;
            out.popups.push({id: `win:${windowId(w)}`, parent: `win:${windowId(parent)}`, ...inCell(parent, r),
                capture: own ? this._streams.capture(w)
                    : {node: 0, x: r.x - mon.x, y: r.y - mon.y, width: mon.width, height: mon.height}});
        }
        return out;
    }

    // --------------------------------------------------------------- signals

    _queueItemsChanged() {
        if (this._itemsIdle)
            return;
        this._itemsIdle = GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {
            this._itemsIdle = 0;
            this._emitToClients('ItemsChanged', null);
            return GLib.SOURCE_REMOVE;
        });
    }

    _queueLayout(urgent = false) {
        if (this._layoutIdle) {
            if (!urgent || this._layoutUrgent)
                return;
            GLib.source_remove(this._layoutIdle);
        }
        this._layoutUrgent = urgent;
        const emit = () => {
            this._layoutIdle = 0;
            this._layoutUrgent = false;
            this._emitLayout();
            return GLib.SOURCE_REMOVE;
        };
        this._layoutIdle = urgent ? GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, emit) :
            GLib.timeout_add(GLib.PRIORITY_DEFAULT_IDLE, 30, emit);
    }

    _emitLayout() {
        if (this._dash?.rescaling)
            return;
        // Window signals fire for moves anywhere; only tell VR when its layout really changed.
        const layout = this._layout();
        this._streams.end();
        for (const w of [...this._cells.keys()]) {
            if (!this._tiles.includes(w) && !this._pins.has(w))
                this._cells.delete(w);
        }
        this._watchStuck();
        const json = JSON.stringify(layout);
        if (json !== this._lastLayoutJson) {
            this._lastLayoutJson = json;
            this._emitToClients('LayoutChanged', new GLib.Variant('(s)', [json]));
        }
        if (this._fresh.size > 0) {
            const shown = new Set(layout.tiles.map(t => t.id).filter(id => !layout.blocked?.includes(id)));
            const intended = this._intendedTileSizes();
            for (const [w, fresh] of this._fresh) {
                if (!shown.has(`win:${windowId(w)}`))
                    continue;
                const want = intended.get(w);
                const sized = this._nearTileSize(w, want);
                if (!sized) {
                    const fr = rectOf(w);
                    const waited = Math.round((GLib.get_monotonic_time() - fresh.since) / 1000);
                    log(`window ${windowId(w)} shown at ${fr.width}x${fr.height} after ${waited} ms, ` +
                        `outside its tile size ${want.width}x${want.height}`);
                }
                activationStage(this._tileJobs.get(w), sized ? 'tile_layout_published' : 'tile_layout_deadline');
                this._forgetFresh(w);
            }
        }
    }

    // Signals go only to approved clients, not to the whole bus: layouts carry window titles.
    _emitToClients(name, params) {
        if (!this._dbus)
            return;
        for (const dest of this._clients.keys()) {
            try {
                Gio.DBus.session.emit_signal(dest, OBJECT_PATH, IFACE_NAME, name, params);
            } catch (e) {
                log(`could not send ${name} to ${dest}: ${e.message}`);
            }
        }
    }

    // ------------------------------------------------------------- indicator

    // A top-bar icon while the dashboard is live, so it never runs unnoticed, with a way to
    // stop it and to withdraw approvals.
    _showIndicator() {
        if (this._indicator)
            return;
        const owner = this._dash?.ownerName;
        const exe = this._clients.get(owner)?.exe ?? 'an unknown program';
        const button = new PanelMenu.Button(0.0, 'Underworld VR dashboard', false);
        button.add_child(new St.Icon({icon_name: 'video-display-symbolic', style_class: 'system-status-icon'}));
        const info = new PopupMenu.PopupMenuItem(`VR dashboard in use by ${GLib.path_get_basename(exe)}`,
            {reactive: false});
        button.menu.addMenuItem(info);
        button.menu.addMenuItem(new PopupMenu.PopupMenuItem(
            'It can see and control windows on the VR dashboard', {reactive: false}));
        button.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        const stop = new PopupMenu.PopupMenuItem('Stop and disconnect VR');
        stop.connect('activate', () => {
            log(`user stopped the dashboard and disconnected ${owner} (${exe})`);
            if (owner) {
                this._clients.delete(owner);
                this._denied.add(owner);
            }
            this._closeDashboard(true);
        });
        button.menu.addMenuItem(stop);
        const forget = new PopupMenu.PopupMenuItem('Forget approved programs');
        forget.connect('activate', () => this._forgetApprovals());
        button.menu.addMenuItem(forget);
        Main.panel.addToStatusArea('underworld-dashboard', button);
        this._indicator = button;
    }

    _hideIndicator() {
        this._indicator?.destroy();
        this._indicator = null;
    }
}
