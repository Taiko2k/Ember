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

// Pack full-size windows in the capture. VR places them using the tile order.
export function packTiles(sizes, gap, maxWidth, defaultHeight) {
    let x = gap;
    let y = gap;
    let rowHeight = defaultHeight;
    let width = 0;
    const rects = sizes.map(({width: tileWidth, height}) => {
        if (x > gap && x + tileWidth + gap > maxWidth) {
            x = gap;
            y += rowHeight + gap;
            rowHeight = 0;
        }
        const rect = {x, y, width: tileWidth, height};
        x += tileWidth + gap;
        width = Math.max(width, x);
        rowHeight = Math.max(rowHeight, height);
        return rect;
    });
    return {rects, width, height: y + rowHeight + gap};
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

// The capture size, in physical pixels. Every change of it makes Mutter reconfigure all
// monitors, the real ones included, so it starts with room for two full-size windows side
// by side and afterwards only grows. `previous` is the last result, or null.
export function captureSize(base, previous, packed, maxPixels) {
    const from = previous ?? {width: 2 * base.width, height: base.height};
    return {
        width: captureDimension(Math.max(from.width, base.width, packed.width), maxPixels),
        height: captureDimension(Math.max(from.height, base.height, packed.height), maxPixels),
    };
}

export function fitsMonitor(rect, monitor) {
    return rect.x >= monitor.x && rect.y >= monitor.y &&
        rect.x + rect.width <= monitor.x + monitor.width + 0.00001 &&
        rect.y + rect.height <= monitor.y + monitor.height + 0.00001;
}

// All rectangles are in stage coordinates. A shared monitor frame can contain both
// the outgoing and the incoming client until Mutter finishes moving the windows.
function intersection(a, b) {
    const x = Math.max(a.x, b.x);
    const y = Math.max(a.y, b.y);
    const width = Math.min(a.x + a.width, b.x + b.width) - x;
    const height = Math.min(a.y + a.height, b.y + b.height) - y;
    return width > 0 && height > 0 ? {x, y, width, height} : null;
}

// Why `captureRect` gives nothing: 'covered' by one of `others`, else 'misplaced'.
export function cropFailure(slot, frame, monitor) {
    return captureRect(slot, frame, monitor, []) ? 'covered' : 'misplaced';
}

export function captureRect(slot, frame, monitor, others) {
    const crop = intersection(slot, frame);
    if (!crop)
        return null;
    if (crop.x < monitor.x || crop.y < monitor.y ||
        crop.x + crop.width > monitor.x + monitor.width ||
        crop.y + crop.height > monitor.y + monitor.height)
        return null;
    // Don't publish a sliver of a client passing through on its way to its slot.
    if (crop.width < Math.min(frame.width, slot.width) - 8 ||
        crop.height < Math.min(frame.height, slot.height) - 8)
        return null;
    return others.some(other => intersection(crop, other)) ? null : crop;
}
