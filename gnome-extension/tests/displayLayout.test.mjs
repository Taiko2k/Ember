// Tests for gnome-extension/underworld@underworld.local/displayLayout.js (pure, runs under node).
// Run from the repository root: node --test gnome-extension/tests/*.test.mjs
//
// States are written in the shape GetCurrentState has after recursiveUnpack().

import assert from 'node:assert/strict';
import {test} from 'node:test';

import {dashboardScales, logicalSize, parseState, planLayout, planRestore, snapshotLayout} from
    '../underworld@underworld.local/displayLayout.js';

const mode = (w, h, hz, current = false) =>
    [`${w}x${h}@${hz.toFixed(3)}`, w, h, hz, 1, [1, 2], current ? {'is-current': true} : {}];
const monitor = (connector, modes) => [[connector, 'VND', 'Test', 'TEST'], modes, {}];
const lm = (x, y, scale, transform, primary, connectors) =>
    [x, y, scale, transform, primary, connectors.map(c => [c, 'VND', 'Test', 'TEST']), {}];
const state = (monitors, logical, layoutMode = 1) =>
    parseState([7, monitors, logical, {'layout-mode': layoutMode}]);

const landscape = (cur = true) => monitor('DP-1', [mode(2560, 1440, 144, cur), mode(1920, 1080, 60)]);
const portrait = (cur = true) => monitor('HDMI-1', [mode(1920, 1080, 60, cur)]);
const virtualMon = (w = 3840, h = 2160) => monitor('Meta-0', [mode(w, h, 60, true)]);

// Portrait monitor on the left (rotated a quarter), landscape primary on the right, lower.
const before = () => state([landscape(), portrait()], [
    lm(1080, 322, 1, 0, true, ['DP-1']),
    lm(0, 0, 1, 1, false, ['HDMI-1']),
]);

// What Mutter does with a monitor set it has no stored layout for: side by side, unrotated.
const reset = () => state([landscape(), portrait(), virtualMon()], [
    lm(0, 0, 1, 0, true, ['DP-1']),
    lm(2560, 0, 1, 0, false, ['HDMI-1']),
    lm(4480, 0, 1, 0, false, ['Meta-0']),
]);

const byConnector = (configs, c) => configs.find(cfg => cfg[5].some(m => m[0] === c));

test('logical size follows scale and rotation', () => {
    assert.deepEqual(logicalSize(1920, 1080, 1, 1, 1), {width: 1080, height: 1920});
    assert.deepEqual(logicalSize(3840, 2160, 2, 0, 1), {width: 1920, height: 1080});
    assert.deepEqual(logicalSize(4800, 2700, 2.5, 0, 1), {width: 1920, height: 1080});
    assert.deepEqual(logicalSize(3840, 2160, 2, 3, 2), {width: 2160, height: 3840}); // physical layout mode
});

test('the virtual monitor is not there yet: no plan', () => {
    assert.equal(planLayout(snapshotLayout(before()), before(), 'Meta-0', 2), null);
});

test('a reset layout gets the rotation, positions and primary back', () => {
    const snap = snapshotLayout(before());
    const plan = planLayout(snap, reset(), 'Meta-0', 2);
    assert.equal(plan.stale, false);
    assert.equal(plan.needsApply, true);
    assert.deepEqual(byConnector(plan.configs, 'HDMI-1'), [0, 0, 1, 1, false, [['HDMI-1', '1920x1080@60.000', {}]]]);
    assert.deepEqual(byConnector(plan.configs, 'DP-1'), [1080, 322, 1, 0, true, [['DP-1', '2560x1440@144.000', {}]]]);
    // Right of the landscape monitor, top-aligned with it, at its own scale.
    assert.deepEqual(byConnector(plan.configs, 'Meta-0'), [3640, 322, 2, 0, false, [['Meta-0', '3840x2160@60.000', {}]]]);
    assert.equal(plan.configs.length, 3);
});

test('once applied, nothing more to do', () => {
    const snap = snapshotLayout(before());
    const applied = state([landscape(), portrait(), virtualMon()], [
        lm(1080, 322, 1, 0, true, ['DP-1']),
        lm(0, 0, 1, 1, false, ['HDMI-1']),
        lm(3640, 322, 2, 0, false, ['Meta-0']),
    ]);
    const plan = planLayout(snap, applied, 'Meta-0', 2);
    assert.equal(plan.needsApply, false);
    assert.deepEqual(plan.virtualRect, {x: 3640, y: 322, width: 1920, height: 1080, scale: 2, transform: 0, primary: false});
});

test('single monitor: unchanged, the dashboard monitor goes to its right', () => {
    const one = state([landscape()], [lm(0, 0, 1, 0, true, ['DP-1'])]);
    const withVirtual = state([landscape(), virtualMon()], [
        lm(0, 0, 1, 0, true, ['DP-1']),
        lm(2560, 0, 1, 0, false, ['Meta-0']),
    ]);
    const plan = planLayout(snapshotLayout(one), withVirtual, 'Meta-0', 2);
    assert.deepEqual(plan.configs, [
        [0, 0, 1, 0, true, [['DP-1', '2560x1440@144.000', {}]]],
        [2560, 0, 2, 0, false, [['Meta-0', '3840x2160@60.000', {}]]],
    ]);
    assert.equal(plan.needsApply, true); // only the scale differs
    const scaled = state([landscape(), virtualMon()], [
        lm(0, 0, 1, 0, true, ['DP-1']),
        lm(2560, 0, 2, 0, false, ['Meta-0']),
    ]);
    assert.equal(planLayout(snapshotLayout(one), scaled, 'Meta-0', 2).needsApply, false);
});

test('portrait monitor on the right: the dashboard monitor goes past it', () => {
    const snapState = state([landscape(), portrait()], [
        lm(0, 400, 1, 0, true, ['DP-1']),
        lm(2560, 0, 1, 3, false, ['HDMI-1']),
    ]);
    const plan = planLayout(snapshotLayout(snapState), reset(), 'Meta-0', 2);
    assert.deepEqual(byConnector(plan.configs, 'HDMI-1').slice(0, 5), [2560, 0, 1, 3, false]);
    assert.deepEqual(byConnector(plan.configs, 'Meta-0').slice(0, 2), [3640, 0]);
});

test('a mode id that changed: same size, nearest refresh', () => {
    const snap = snapshotLayout(before());
    const now = reset();
    now.monitors.find(m => m.connector === 'DP-1').modes = [
        {id: '2560x1440@143.912', width: 2560, height: 1440, refresh: 143.912, current: false, preferred: false},
        {id: '2560x1440@59.951', width: 2560, height: 1440, refresh: 59.951, current: true, preferred: false},
    ];
    const plan = planLayout(snap, now, 'Meta-0', 2);
    assert.equal(byConnector(plan.configs, 'DP-1')[5][0][1], '2560x1440@143.912');
});

test('a monitor unplugged meanwhile: keep the current layout of the rest', () => {
    const snap = snapshotLayout(before());
    const now = state([landscape(), virtualMon()], [
        lm(0, 0, 1, 0, true, ['DP-1']),
        lm(2560, 0, 1, 0, false, ['Meta-0']),
    ]);
    const plan = planLayout(snap, now, 'Meta-0', 2);
    assert.equal(plan.stale, true);
    assert.deepEqual(plan.configs, [
        [0, 0, 1, 0, true, [['DP-1', '2560x1440@144.000', {}]]],
        [2560, 0, 2, 0, false, [['Meta-0', '3840x2160@60.000', {}]]],
    ]);
    assert.deepEqual(plan.snapshot.present, ['DP-1']);
});

test('no snapshot (it could not be read): behaves as before, scale only', () => {
    const plan = planLayout(null, reset(), 'Meta-0', 2);
    // At x = 4480 and 200% a full-size capture would pass the GPU limit, so it goes below.
    assert.equal(plan.stale, true);
    assert.deepEqual(byConnector(plan.configs, 'HDMI-1').slice(0, 5), [2560, 0, 1, 0, false]);
    assert.deepEqual(byConnector(plan.configs, 'Meta-0').slice(0, 3), [0, 1440, 2]);
});

test('a disabled monitor stays disabled', () => {
    const snapState = state([landscape(), portrait()], [lm(0, 0, 1, 0, true, ['DP-1'])]);
    const plan = planLayout(snapshotLayout(snapState), reset(), 'Meta-0', 2);
    assert.equal(byConnector(plan.configs, 'HDMI-1'), undefined);
    assert.equal(plan.configs.length, 2);
});

test('mirrored monitors keep sharing one logical monitor', () => {
    const snapState = state([landscape(), monitor('HDMI-1', [mode(2560, 1440, 60, true)])], [
        lm(0, 0, 1, 0, true, ['DP-1', 'HDMI-1']),
    ]);
    const now = state([landscape(), monitor('HDMI-1', [mode(2560, 1440, 60, true)]), virtualMon()], [
        lm(0, 0, 1, 0, true, ['DP-1']),
        lm(2560, 0, 1, 0, false, ['HDMI-1']),
        lm(5120, 0, 1, 0, false, ['Meta-0']),
    ]);
    const plan = planLayout(snapshotLayout(snapState), now, 'Meta-0', 2);
    assert.equal(plan.configs.length, 2);
    assert.deepEqual(plan.configs[0][5].map(m => m[0]), ['DP-1', 'HDMI-1']);
    assert.deepEqual(plan.configs[1].slice(0, 2), [2560, 0]);
});

test('snapshot leaves out virtual monitors that already existed', () => {
    const snapState = state([landscape(), virtualMon()], [
        lm(0, 0, 1, 0, true, ['DP-1']),
        lm(2560, 0, 2, 0, false, ['Meta-0']),
    ]);
    const snap = snapshotLayout(snapState, ['Meta-0']);
    assert.deepEqual(snap.present, ['DP-1']);
    assert.equal(snap.logical.length, 1);
});

test('after closing: put the snapshot back only when Mutter did not', () => {
    const snap = snapshotLayout(before());
    assert.equal(planRestore(snap, before()), null);
    const linear = state([landscape(), portrait()], [
        lm(0, 0, 1, 0, true, ['DP-1']),
        lm(2560, 0, 1, 0, false, ['HDMI-1']),
    ]);
    assert.deepEqual(planRestore(snap, linear), [
        [1080, 322, 1, 0, true, [['DP-1', '2560x1440@144.000', {}]]],
        [0, 0, 1, 1, false, [['HDMI-1', '1920x1080@60.000', {}]]],
    ]);
    const unplugged = state([landscape()], [lm(0, 0, 1, 0, true, ['DP-1'])]);
    assert.equal(planRestore(snap, unplugged), null);
    assert.equal(planRestore(null, linear), null);
});

test('dashboard UI scale uses only the current virtual mode and keeps physical modes', () => {
    const virtual = virtualMon();
    virtual[1][0][5] = [3, 2, 1.501, 1, 2, 0.75];
    const now = state([landscape(), virtual], [
        lm(0, 0, 1, 0, true, ['DP-1']), lm(2560, 0, 2, 0, false, ['Meta-0']),
    ]);
    assert.deepEqual(dashboardScales(now, 'Meta-0'), [1, 1.501, 2, 3]);
    const snap = snapshotLayout(now, ['Meta-0']);
    const original = planLayout(snap, now, 'Meta-0', 2);
    const scaled = planLayout(snap, now, 'Meta-0', 3);
    assert.deepEqual(scaled.configs[0], original.configs[0]);
    assert.deepEqual(scaled.configs[1][5], original.configs[1][5]);
    assert.equal(scaled.virtualRect.width, 1280);
    assert.equal(scaled.virtualRect.height, 720);
    assert.deepEqual(dashboardScales({...now, globalScale: true}, 'Meta-0'), []);
    assert.deepEqual(dashboardScales({...now, layoutMode: 2}, 'Meta-0'), []);
});

test('the dashboard monitor goes below when it would pass the GPU coordinate limit', () => {
    // At 250% and x = 3640, 7680 px end at 16780, past 16384.
    const plan = planLayout(snapshotLayout(before()), reset(), 'Meta-0', 2.5);
    assert.deepEqual(byConnector(plan.configs, 'Meta-0').slice(0, 2), [0, 1920]);
    assert.deepEqual(byConnector(plan.configs, 'DP-1').slice(0, 5), [1080, 322, 1, 0, true]);
    assert.deepEqual(byConnector(plan.configs, 'HDMI-1').slice(0, 5), [0, 0, 1, 1, false]);
    // One ordinary monitor leaves enough room on the right.
    const one = state([landscape()], [lm(0, 0, 1, 0, true, ['DP-1'])]);
    const now = state([landscape(), virtualMon(7680)], [
        lm(0, 0, 1, 0, true, ['DP-1']), lm(2560, 0, 1, 0, false, ['Meta-0'])]);
    assert.deepEqual(byConnector(planLayout(snapshotLayout(one), now, 'Meta-0', 2.5).configs, 'Meta-0').slice(0, 2), [2560, 0]);
});
