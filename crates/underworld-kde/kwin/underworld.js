// Underworld's hands inside KWin: tells underworld-kde-bridge about the windows and does what it asks.
// The bridge loads this script when it starts and unloads it when it ends; nothing to install.
//
// A KWin script can call D-Bus but not be called. So it keeps one `Next` call waiting at the
// bridge, whose answer is a list of commands, and sends what changed with `Event` (JSON both ways).

// The bridge's own bus name, filled in when it loads this: the public one would start a new bridge
// after a crash.
const SERVICE = "@BRIDGE@", PATH = "/org/underworld/KWin", IFACE = "org.underworld.KWin1";
const BATCH_MS = 4; // changes this close together go out as one event
const SETTLE_MS = 150, SETTLE_TRIES = 5; // when an output goes away
const LOST_MS = 25000; // without an answer for this long the bridge is gone (it answers every 10 s)

const known = new Map(); // id -> the facts last sent, as JSON
const kept = new Map(); // id -> how a window was before it went to VR
const sent = {};
let vrOutput = ""; // name of the dashboard's output while there is one
let answeredAt = Date.now();

const timers = new Set(); // one without a reference is collected before it fires

function timer(ms, repeat, fn) {
    const t = new QTimer();
    timers.add(t);
    t.interval = ms;
    t.singleShot = !repeat;
    t.timeout.connect(fn);
    return t;
}

// The host's own transparent window (crates/underworld-dnd) that takes drops and starts drags for VR.
const isDragSurface = w => w.desktopFileName === "org.underworld.DragSurface";

const idOf = w => String(w.internalId);
const find = id => workspace.stackingOrder.find(w => idOf(w) === id && !w.deleted);
const rect = r => [r.x, r.y, r.width, r.height];
const alive = w => w && !w.deleted && w.managed;

function facts(w) {
    return {
        title: w.caption, pid: w.pid, app: w.desktopFileName, cls: String(w.resourceClass), name: String(w.resourceName),
        drag: isDragSurface(w),
        eligible: w.normalWindow && !w.skipTaskbar && !w.transient && !isDragSurface(w),
        // Closes as soon as the user does something else, and is always on top.
        // X11 menus are only known by placing themselves (not managed by KWin).
        menu: !w.managed || w.popupWindow || w.popupMenu || w.dropdownMenu || w.tooltip || w.comboBox || w.dndIcon,
        shell: isDragSurface(w) || w.desktopWindow || w.dock || w.notification || w.criticalNotification || w.onScreenDisplay || w.splash || w.inputMethod,
        parent: w.transientFor ? idOf(w.transientFor) : null,
        rect: rect(w.frameGeometry), output: w.output ? w.output.name : "",
        min: [w.minSize.width, w.minSize.height], max: [w.maxSize.width, w.maxSize.height],
        resizable: w.resizeable, minimized: w.minimized, fullscreen: w.fullScreen, maximized: w.maximizeMode,
    };
}

// Everything that changed since the last event. `done`: the number of a finished `sync`.
function flush(done) {
    const event = {};
    const windows = {};
    const order = [];
    for (const w of workspace.stackingOrder) {
        if (w.deleted || w.outline)
            continue;
        const id = idOf(w);
        order.push(id);
        const f = facts(w);
        const json = JSON.stringify(f);
        if (known.get(id) !== json) {
            known.set(id, json);
            windows[id] = f;
        }
    }
    const present = new Set(order);
    for (const id of [...known.keys()]) {
        if (!present.has(id)) {
            known.delete(id);
            windows[id] = null;
        }
    }
    if (Object.keys(windows).length)
        event.windows = windows;
    const rest = {
        order,
        active: workspace.activeWindow ? idOf(workspace.activeWindow) : null,
        cursor: [workspace.cursorPos.x, workspace.cursorPos.y],
        screens: workspace.screens.map(s => ({name: s.name, rect: rect(s.geometry), scale: s.devicePixelRatio,
            area: rect(workspace.clientArea(KWin.MaximizeArea, s, workspace.currentDesktop))})),
        primary: workspace.screenOrder.length ? workspace.screenOrder[0].name : "",
    };
    for (const key in rest) {
        const json = JSON.stringify(rest[key]);
        if (sent[key] !== json) {
            sent[key] = json;
            event[key] = rest[key];
        }
    }
    if (done !== undefined)
        event.done = done;
    if (Object.keys(event).length)
        callDBus(SERVICE, PATH, IFACE, "Event", JSON.stringify(event));
}

const batch = timer(BATCH_MS, false, () => flush());
function mark() {
    if (!batch.active)
        batch.start();
}

function watch(w) {
    for (const signal of ["frameGeometryChanged", "captionChanged", "minimizedChanged", "fullScreenChanged", "maximizedChanged",
        "outputChanged", "stackingOrderChanged", "transientChanged", "skipTaskbarChanged", "desktopFileNameChanged",
        "windowClassChanged"]) {
        if (w[signal])
            w[signal].connect(mark);
    }
}

// ---- windows going to VR and back

// Remembers how the window is and makes it fit for VR: on every virtual desktop (switching
// desktops must not take it away), in the normal layer, without KWin's title bar.
function take(w, home) {
    const id = idOf(w);
    if (kept.has(id))
        return;
    // Copies: KWin's own values change with the window.
    const [x, y, width, height] = home || rect(w.frameGeometry);
    kept.set(id, {rect: {x, y, width, height}, maximized: w.maximizeMode, fullscreen: w.fullScreen,
        minimized: w.minimized, desktops: Array.from(w.desktops, d => d.id), activities: Array.from(w.activities), noBorder: w.noBorder, above: w.keepAbove, below: w.keepBelow});
    w.desktops = [];
    w.activities = [];
    w.keepAbove = w.keepBelow = false;
    w.noBorder = true;
}

function untake(w) {
    const k = kept.get(idOf(w));
    if (!k)
        return null;
    kept.delete(idOf(w));
    w.noBorder = k.noBorder;
    w.keepAbove = k.above;
    w.keepBelow = k.below;
    // None means all of them.
    w.desktops = workspace.desktops.filter(d => k.desktops.includes(d.id));
    w.activities = k.activities;
    return k;
}

function place(w, r) {
    if (w.fullScreen)
        w.fullScreen = false;
    if (w.maximizeMode)
        w.setMaximize(false, false);
    if (w.tile)
        w.tile = null;
    const now = w.frameGeometry;
    w.frameGeometry = w.resizeable ? {x: r[0], y: r[1], width: r[2], height: r[3]} :
        {x: r[0], y: r[1], width: now.width, height: now.height};
}

// The bridge is gone (a crash): put every window back as it was.
function restoreAll() {
    vrOutput = "";
    const screens = workspace.screens;
    const back = [];
    for (const id of [...kept.keys()]) {
        const w = find(id);
        const k = kept.get(id);
        if (!alive(w)) {
            kept.delete(id);
            continue;
        }
        untake(w);
        const r = k.rect;
        const inside = s => r.x >= s.geometry.x && r.y >= s.geometry.y && r.x < s.geometry.x + s.geometry.width &&
            r.y < s.geometry.y + s.geometry.height;
        const g = screens[0].geometry;
        const to = screens.some(inside) ? rect(r) : [g.x + 40, g.y + 40, Math.min(r.width, g.width - 80), Math.min(r.height, g.height - 80)];
        place(w, to);
        back.push([id, k, to]);
    }
    // KWin and the apps still react to the output going away (title bars, the scale of X11
    // windows), so check a few times; the other states go on top of the right size.
    let tries = SETTLE_TRIES;
    const settle = timer(SETTLE_MS, true, () => {
        tries--;
        for (const [id, k, to] of back) {
            const w = find(id);
            if (!alive(w) || kept.has(id))
                continue;
            if (rect(w.frameGeometry).some((v, i) => Math.abs(v - to[i]) > 1))
                place(w, to);
            if (tries)
                continue;
            if (k.maximized)
                w.setMaximize((k.maximized & 1) !== 0, (k.maximized & 2) !== 0);
            w.fullScreen = k.fullscreen;
            w.minimized = k.minimized;
        }
        if (!tries) {
            settle.stop();
            timers.delete(settle);
        }
    });
    settle.start();
}

const commands = {
    place(c, w) {
        take(w, c.home);
        if (w.minimized)
            w.minimized = false;
        place(w, c.rect);
    },
    // Back to the desktop's own settings, at a place there.
    give(c, w) {
        untake(w);
        place(w, c.rect);
    },
    move(c, w) {
        place(w, c.rect);
    },
    // The states a window had on the desktop, once it is back at its normal size.
    state(c, w) {
        if (c.maximized)
            w.setMaximize((c.maximized & 1) !== 0, (c.maximized & 2) !== 0);
        if (c.fullscreen)
            w.fullScreen = true;
        if (c.minimized)
            w.minimized = true;
    },
    // The drag window: under the pointer, or out of the way below everything.
    under(c, w) {
        w.keepBelow = false;
        w.frameGeometry = {x: c.rect[0], y: c.rect[1], width: c.rect[2], height: c.rect[3]};
        workspace.raiseWindow(w);
    },
    aside(c, w) {
        w.skipTaskbar = w.skipSwitcher = w.skipPager = true;
        w.noBorder = true;
        w.desktops = [];
        w.frameGeometry = {x: c.rect[0], y: c.rect[1], width: c.rect[2], height: c.rect[3]};
        w.keepBelow = true;
        if (workspace.activeWindow === w)
            workspace.activeWindow = c.focus ? find(c.focus) || null : null;
    },
    raise(c, w) {
        workspace.raiseWindow(w);
    },
    activate(c, w) {
        if (w.minimized)
            w.minimized = false;
        workspace.activeWindow = w;
    },
    close(c, w) {
        w.closeWindow();
    },
    output(c) {
        vrOutput = c.name;
    },
    sync(c) {
        flush(c.n);
    },
};
const GLOBAL = new Set(["output", "sync"]);

function run(list) {
    for (const c of list) {
        const w = GLOBAL.has(c.do) ? null : find(c.id);
        if (!GLOBAL.has(c.do) && !alive(w))
            continue;
        try {
            commands[c.do](c, w);
        } catch (e) {
            print(`underworld: ${c.do}: ${e}`);
        }
    }
}

function next() {
    callDBus(SERVICE, PATH, IFACE, "Next", answer => {
        answeredAt = Date.now();
        try {
            run(JSON.parse(answer));
        } catch (e) {
            print(`underworld: ${e}`);
        }
        next();
        mark();
    });
}

const watchdog = timer(5000, true, () => {
    if (kept.size && Date.now() - answeredAt > LOST_MS)
        restoreAll();
});
watchdog.start();

workspace.windowAdded.connect(w => {
    watch(w);
    mark();
});
workspace.windowRemoved.connect(w => {
    kept.delete(idOf(w));
    mark();
});
workspace.windowActivated.connect(mark);
workspace.cursorPosChanged.connect(mark);
workspace.screensChanged.connect(() => {
    // The output goes away with the bridge's connection to KWin.
    if (vrOutput && !workspace.screens.some(s => s.name === vrOutput))
        restoreAll();
    mark();
});
workspace.virtualScreenGeometryChanged.connect(mark);
workspace.windowList().forEach(watch);
flush();
next();
