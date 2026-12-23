// A first frame on the virtual monitor may already fill a VR tile.
// Keep smaller natural sizes and fit large ones proportionally to the desktop.
export function desktopSize(first, area) {
    const width = Math.round(area.width * 0.7);
    const height = Math.round(area.height * 0.7);
    if (!first || first.width <= 0 || first.height <= 0)
        return {width, height};
    const fillsOutput = first.width >= first.workWidth * 0.9 || first.height >= first.workHeight * 0.9;
    const factor = Math.min(1, width / first.width, height / first.height, fillsOutput ? 0.75 : 1);
    return {width: Math.round(first.width * factor), height: Math.round(first.height * factor)};
}

export function fitsDesktopSize(rect, area) {
    return rect && rect.width > 0 && rect.height > 0 &&
        rect.width <= area.width && rect.height <= area.height;
}

// A remembered position still needs to fit the work area after a monitor move.
// Discard oversized sizes that may have been observed during a VR handoff.
export function desktopRestoreRect(savedRect, oldArea, area, natural) {
    const remembered = fitsDesktopSize(savedRect, area);
    const naturalSize = fitsDesktopSize(natural, area) ? natural : null;
    const {width, height} = remembered ? savedRect : desktopSize(naturalSize, area);
    const x = oldArea && Number.isFinite(savedRect?.x)
        ? savedRect.x + area.x - oldArea.x : area.x + Math.round((area.width - width) / 2);
    const y = oldArea && Number.isFinite(savedRect?.y)
        ? savedRect.y + area.y - oldArea.y : area.y + Math.round((area.height - height) / 2);
    return {
        x: Math.max(area.x, Math.min(x, area.x + area.width - width)),
        y: Math.max(area.y, Math.min(y, area.y + area.height - height)),
        width,
        height,
    };
}

// Every window VR shows lies in the same place on the dashboard monitor, one on top of the
// other, and has its own stream. So that one position still names one window, each window gets
// a cell: its own stretch of the x axis, this many logical px wide. VR only sees and sends
// positions with the cell included. (underworld-layout has the same number.)
export const CELL = 16384;

// The window's cell and the position on the monitor, from a position VR sent. A menu may reach
// a little over the left edge of the monitor.
export function fromCell(x) {
    const cell = Math.max(0, Math.floor((x + CELL / 4) / CELL));
    return {cell, x: x - cell * CELL};
}

export function freeCell(used) {
    let cell = 0;
    while (used.has(cell))
        cell++;
    return cell;
}

// Common monitor scales, including 250%, need whole logical dimensions.
// Multiples of 60 also preserve 125%, 150%, 300% and 400%.
export function captureDimension(pixels, maxPixels) {
    for (const step of [60, 10, 2]) {
        const aligned = step * Math.ceil(pixels / step);
        if (aligned <= maxPixels)
            return aligned;
    }
    return maxPixels;
}

// The dashboard monitor's size in physical pixels: one full-size window. Every change makes
// Mutter reconfigure all monitors, the real ones included. So when a window is made larger than
// the monitor, it grows once, to `largest` (the largest a window can get), and stays that way.
export function monitorSize(base, previous, windows, largest, maxPixels) {
    const now = previous ?? base;
    if (windows.every(w => w.width <= now.width && w.height <= now.height))
        return {width: now.width, height: now.height};
    const side = key => captureDimension(
        Math.max(now[key], largest[key], ...windows.map(w => w[key])), maxPixels);
    return {width: side('width'), height: side('height')};
}

export function fitsMonitor(rect, monitor) {
    return rect.x >= monitor.x && rect.y >= monitor.y &&
        rect.x + rect.width <= monitor.x + monitor.width + 0.00001 &&
        rect.y + rect.height <= monitor.y + monitor.height + 0.00001;
}

// Puts window `x` into the row of a main window (or null) and side windows. `slot`: -1 = a new
// side slot at the end, 0 = the main slot, n = the n-th side slot, null = back where it came
// from. `from`: the slot it was taken out of (0 = main, n = the n-th side slot), null for a
// floating window. No window ever leaves the row: one from a slot swaps with the window it is
// dropped on, a floating one pushes that window and those after it to the right.
// (underworld-layout predicts the same, `drop_in_row`, tested with the same cases.)
export function dropInRow(main, sides, x, slot, from) {
    sides = [...sides];
    // Something else took the main slot meanwhile: there is no place to swap from.
    if (from === 0 && main)
        from = null;
    // Where its own side slot was, between the other side windows.
    const gap = Math.min(Math.max(from ?? 1, 1) - 1, sides.length);
    if (slot === null) {
        if (from > 0) {
            sides.splice(gap, 0, x);
            return {main, sides};
        }
        slot = 0;
    }
    if (slot < 0) {
        sides.push(x);
        return {main, sides};
    }
    if (slot === 0) {
        if (main)
            sides.splice(gap, 0, main);
        return {main: x, sides};
    }
    const there = Math.min(slot - 1, sides.length);
    if (from === null || there === sides.length) {
        sides.splice(there, 0, x);
        return {main, sides};
    }
    const old = sides[there];
    sides[there] = x;
    if (from === 0)
        return {main: old, sides};
    sides.splice(gap, 0, old);
    return {main, sides};
}
