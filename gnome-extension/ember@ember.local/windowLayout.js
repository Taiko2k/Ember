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
// positions with the cell included. (ember-layout has the same number.)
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
