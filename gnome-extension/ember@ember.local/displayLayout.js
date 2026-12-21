// Keeping the desktop's monitor layout while the dashboard monitor exists.
//
// When the dashboard's virtual monitor appears, Mutter sees a set of monitors it has no
// stored configuration for, so it lays everything out from scratch: rotated monitors go
// back to landscape, positions and the primary monitor can change. These helpers take a
// snapshot of the layout before the virtual monitor is created and plan one
// ApplyMonitorsConfig that puts the other monitors back exactly as they were and adds the
// dashboard monitor, at its scale, beside them.
//
// Pure functions over plain data (GetCurrentState after recursiveUnpack), with no GNOME
// imports, so they also run under node for tests.
//
// GetCurrentState returns (u serial, a((ssss)a(siiddada{sv})a{sv}) monitors,
// a(iiduba(ssss)a{sv}) logical_monitors, a{sv} properties); ApplyMonitorsConfig takes
// logical monitors as a(iiduba(ssa{sv})).

export const LAYOUT_LOGICAL = 1;
export const LAYOUT_PHYSICAL = 2;

const SCALE_EPSILON = 0.001;

// GPUs draw nothing beyond this coordinate, and Mutter draws a monitor at its position times
// its scale. A monitor reaching past it is captured shifted, with parts missing.
const MAX_COORDINATE = 16384;
// Largest side the capture can grow to; its place must stay right while it grows.
const MAX_CAPTURE = 8192;

// [serial, monitors, logical, props] -> a friendlier shape.
export function parseState(unpacked) {
    const [serial, monitors, logical, props] = unpacked;
    return {
        serial,
        globalScale: !!props?.['global-scale-required'],
        layoutMode: props?.['layout-mode'] ?? LAYOUT_LOGICAL,
        monitors: monitors.map(([spec, modes]) => ({
            connector: spec[0],
            modes: modes.map(([id, width, height, refresh, , scales, mprops]) => ({
                id, width, height, refresh, scales,
                current: !!mprops?.['is-current'],
                preferred: !!mprops?.['is-preferred'],
            })),
        })),
        logical: logical.map(([x, y, scale, transform, primary, specs]) => ({
            x, y, scale, transform, primary,
            connectors: specs.map(spec => spec[0]),
        })),
    };
}

function currentMode(monitor) {
    return monitor.modes.find(m => m.current) ?? monitor.modes.find(m => m.preferred) ??
        monitor.modes[0] ?? null;
}

// Use the exact floating-point values advertised by this mode. A fractional
// scale can be slightly different from the percentage displayed in Settings.
export function dashboardScales(state, connector) {
    const monitor = state.monitors.find(m => m.connector === connector);
    if (!monitor || state.globalScale || state.layoutMode !== LAYOUT_LOGICAL)
        return [];
    const scales = currentMode(monitor)?.scales ?? [];
    return [...new Set(scales.filter(s => Number.isFinite(s) && s >= 1 && s <= 4))]
        .sort((a, b) => a - b);
}

// The layout of every monitor except `exclude` (connectors), to put back later.
export function snapshotLayout(state, exclude = []) {
    const skip = new Set(exclude);
    const present = state.monitors.map(m => m.connector).filter(c => !skip.has(c)).sort();
    const logical = [];
    for (const lm of state.logical) {
        if (lm.connectors.some(c => skip.has(c)))
            continue;
        const monitors = [];
        for (const connector of lm.connectors) {
            const mon = state.monitors.find(m => m.connector === connector);
            const mode = mon && currentMode(mon);
            if (!mode)
                continue;
            monitors.push({connector, modeId: mode.id, width: mode.width, height: mode.height,
                refresh: mode.refresh});
        }
        if (monitors.length > 0) {
            logical.push({x: lm.x, y: lm.y, scale: lm.scale, transform: lm.transform,
                primary: lm.primary, monitors});
        }
    }
    return {layoutMode: state.layoutMode, present, logical};
}

// Size a logical monitor takes up in the global layout.
export function logicalSize(width, height, scale, transform, layoutMode) {
    // Transforms 1, 3, 5 and 7 turn the monitor a quarter.
    const turned = (transform & 1) === 1;
    let w = turned ? height : width;
    let h = turned ? width : height;
    if (layoutMode !== LAYOUT_PHYSICAL) {
        w = Math.round(w / scale);
        h = Math.round(h / scale);
    }
    return {width: w, height: h};
}

// The mode to use now for a snapshot monitor: the same mode id if it still exists,
// otherwise the same size at the nearest refresh rate, otherwise its current mode.
function pickMode(snap, monitor) {
    const same = monitor.modes.find(m => m.id === snap.modeId);
    if (same)
        return same;
    const sized = monitor.modes.filter(m => m.width === snap.width && m.height === snap.height);
    if (sized.length > 0)
        return sized.reduce((a, b) => Math.abs(b.refresh - snap.refresh) < Math.abs(a.refresh - snap.refresh) ? b : a);
    return currentMode(monitor);
}

function sameSet(a, b) {
    if (a.length !== b.length)
        return false;
    const s = new Set(a);
    return b.every(x => s.has(x));
}

// Where the virtual monitor goes: right of the rightmost monitor, top-aligned with it (the
// topmost one if several end at the same edge). When a full-size capture there would pass
// MAX_COORDINATE: below the lowest monitor, left-aligned with it.
function placeVirtual(others, factor) {
    if (others.length === 0)
        return {x: 0, y: 0};
    const right = others.reduce((a, p) => p.x + p.width > a.x + a.width ||
        (p.x + p.width === a.x + a.width && p.y < a.y) ? p : a);
    const low = others.reduce((a, p) => p.y + p.height > a.y + a.height ||
        (p.y + p.height === a.y + a.height && p.x < a.x) ? p : a);
    const beside = {x: right.x + right.width, y: right.y};
    const below = {x: low.x, y: low.y + low.height};
    const reach = p => Math.max(p.x, p.y) * factor + MAX_CAPTURE;
    return reach(beside) <= MAX_COORDINATE || reach(beside) <= reach(below) ? beside : below;
}

// Plan the configuration that restores `snapshot` for the other monitors and adds the
// virtual monitor `virtual` (connector) at `scale` beside them (placeVirtual). Nothing the
// snapshot covers moves.
//
// Returns null when the virtual monitor is not in `state` yet. Otherwise
// {configs, needsApply, virtualRect, snapshot, stale}: `configs` is ApplyMonitorsConfig's
// logical monitor list; `needsApply` is false when the current state already matches;
// `stale` means the set of other monitors changed since the snapshot (a monitor plugged
// in or out), so the snapshot was replaced by their current layout.
export function planLayout(snapshot, state, virtual, scale) {
    const vmon = state.monitors.find(m => m.connector === virtual);
    const vmode = vmon && currentMode(vmon);
    if (!vmode)
        return null;
    const layoutMode = state.layoutMode;
    let stale = false;
    const present = state.monitors.map(m => m.connector).filter(c => c !== virtual);
    if (!snapshot || !sameSet(present, snapshot.present) || snapshot.layoutMode !== layoutMode) {
        snapshot = snapshotLayout(state, [virtual]);
        stale = true;
    }

    const planned = [];
    for (const lm of snapshot.logical) {
        const monitors = [];
        for (const snap of lm.monitors) {
            const mon = state.monitors.find(m => m.connector === snap.connector);
            const mode = mon && pickMode(snap, mon);
            if (mode)
                monitors.push({connector: snap.connector, mode});
        }
        if (monitors.length === 0)
            continue;
        const first = monitors[0].mode;
        const size = logicalSize(first.width, first.height, lm.scale, lm.transform, layoutMode);
        planned.push({x: lm.x, y: lm.y, ...size, scale: lm.scale, transform: lm.transform,
            primary: lm.primary, monitors});
    }

    const vsize = logicalSize(vmode.width, vmode.height, scale, 0, layoutMode);
    const vrect = {...placeVirtual(planned, layoutMode === LAYOUT_PHYSICAL ? 1 : scale), ...vsize};
    if (!planned.some(p => p.primary)) {
        // No monitor was primary (only the dashboard monitor before?): keep Mutter's choice.
        const cur = state.logical.find(lm => lm.primary);
        const keep = cur && planned.find(p => p.monitors.some(m => cur.connectors.includes(m.connector)));
        if (keep)
            keep.primary = true;
    }
    const vprimary = !planned.some(p => p.primary);
    planned.push({...vrect, scale, transform: 0, primary: vprimary,
        monitors: [{connector: virtual, mode: vmode}]});

    // Mutter wants the layout to start at 0,0. A valid snapshot already does; this only
    // guards against an odd one.
    const minX = Math.min(...planned.map(p => p.x));
    const minY = Math.min(...planned.map(p => p.y));
    for (const p of planned) {
        p.x -= minX;
        p.y -= minY;
    }

    const configs = planned.map(p => [p.x, p.y, p.scale, p.transform, p.primary,
        p.monitors.map(m => [m.connector, m.mode.id, {}])]);
    const virtualRect = {...planned[planned.length - 1]};
    delete virtualRect.monitors;
    return {configs, needsApply: !matchesState(planned, state), virtualRect, snapshot, stale};
}

function matchesState(planned, state) {
    if (planned.length !== state.logical.length)
        return false;
    for (const p of planned) {
        const connectors = p.monitors.map(m => m.connector);
        const lm = state.logical.find(l => sameSet(l.connectors, connectors));
        if (!lm || lm.x !== p.x || lm.y !== p.y || lm.transform !== p.transform ||
            lm.primary !== p.primary || Math.abs(lm.scale - p.scale) > SCALE_EPSILON)
            return false;
        for (const m of p.monitors) {
            const mon = state.monitors.find(x => x.connector === m.connector);
            if (currentMode(mon)?.id !== m.mode.id)
                return false;
        }
    }
    return true;
}

// After the dashboard monitor is gone: the configuration that puts `snapshot` back, or
// null when nothing needs doing (Mutter already restored it, or the monitors changed).
export function planRestore(snapshot, state) {
    if (!snapshot || snapshot.logical.length === 0)
        return null;
    const present = state.monitors.map(m => m.connector);
    if (!sameSet(present, snapshot.present) || snapshot.layoutMode !== state.layoutMode)
        return null;
    const planned = [];
    for (const lm of snapshot.logical) {
        const monitors = [];
        for (const snap of lm.monitors) {
            const mon = state.monitors.find(m => m.connector === snap.connector);
            const mode = mon && pickMode(snap, mon);
            if (mode)
                monitors.push({connector: snap.connector, mode});
        }
        if (monitors.length > 0)
            planned.push({x: lm.x, y: lm.y, scale: lm.scale, transform: lm.transform,
                primary: lm.primary, monitors});
    }
    if (matchesState(planned, state))
        return null;
    return planned.map(p => [p.x, p.y, p.scale, p.transform, p.primary,
        p.monitors.map(m => [m.connector, m.mode.id, {}])]);
}
