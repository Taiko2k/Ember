// All rectangles are in stage coordinates. A shared monitor frame can contain both
// the outgoing and the incoming client until Mutter finishes moving the windows.
function intersection(a, b) {
    const x = Math.max(a.x, b.x);
    const y = Math.max(a.y, b.y);
    const width = Math.min(a.x + a.width, b.x + b.width) - x;
    const height = Math.min(a.y + a.height, b.y + b.height) - y;
    return width > 0 && height > 0 ? {x, y, width, height} : null;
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
