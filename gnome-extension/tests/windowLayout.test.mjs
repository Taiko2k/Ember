import assert from 'node:assert/strict';
import {test} from 'node:test';
import {CELL, captureDimension, desktopRestoreRect, desktopSize, dropInRow, freeCell, fromCell, monitorSize} from '../underworld@underworld.local/windowLayout.js';

test('the resized stream keeps whole logical dimensions at 250%', () => {
    assert.equal(captureDimension(6432, 8192), 6480);
    assert.equal(captureDimension(2160, 8192), 2160);
    assert.equal(captureDimension(3059 * 2.5, 8192), 7680);
    assert.equal(captureDimension(8162, 8192), 8170);
    assert.equal(captureDimension(8189, 8192), 8190);
    assert.equal(captureDimension(8200, 8192), 8192);
});

test('restore validates saved geometry even on the same monitor', () => {
    const area = {x: 1080, y: 322, width: 2560, height: 1080};
    const stale = {x: 1080, y: 322, width: 4056, height: 1080};
    const natural = {width: 1280, height: 720};
    assert.deepEqual(desktopRestoreRect(stale, area, area, natural),
        {x: 1080, y: 322, ...natural});
    const normal = {x: 1500, y: 400, width: 1280, height: 720};
    assert.deepEqual(desktopRestoreRect(normal, area, area, natural), normal);
    assert.deepEqual(desktopRestoreRect({...normal, x: 3500}, area, area, natural),
        {...normal, x: 2360});
});

test('desktop fallback keeps a small natural size and reduces a dashboard-sized frame', () => {
    const area = {width: 1920, height: 1080};
    assert.deepEqual(desktopSize(null, area), {width: 1344, height: 756});
    assert.deepEqual(desktopSize({width: 720, height: 480}, area), {width: 720, height: 480});
    const tile = {width: 1510, height: 838, workWidth: 1536, workHeight: 864};
    assert.deepEqual(desktopSize(tile, area), {width: 1133, height: 629});
    assert.deepEqual(desktopSize(tile, {width: 1280, height: 720}), {width: 896, height: 497});
});

test('a position from VR names its window and its place on the monitor', () => {
    assert.deepEqual(fromCell(700), {cell: 0, x: 700});
    assert.deepEqual(fromCell(3 * CELL + 13), {cell: 3, x: 13});
    // A menu can hang over the left edge of the monitor.
    assert.deepEqual(fromCell(2 * CELL - 40), {cell: 2, x: -40});
    assert.deepEqual(fromCell(-40), {cell: 0, x: -40});
    // The widest monitor (8192 px at 100%) stays inside its cell.
    assert.deepEqual(fromCell(CELL + 8191), {cell: 1, x: 8191});
});

test('a window keeps its cell when others leave, and free cells are used again', () => {
    assert.equal(freeCell(new Set()), 0);
    assert.equal(freeCell(new Set([0, 1])), 2);
    assert.equal(freeCell(new Set([1, 2])), 0);
});

test('the monitor has the size of one window and grows once', () => {
    const base = {width: 3840, height: 2160};
    const largest = {width: 4865, height: 3089};
    const size = (previous, ...windows) => monitorSize(base, previous, windows, largest, 8192);
    assert.deepEqual(size(null, base, base, base), base);
    const grown = size(base, {width: 3900, height: 1000});
    assert.deepEqual(grown, {width: 4920, height: 3120});
    // Further resizing and leaving windows change nothing.
    assert.deepEqual(size(grown, {width: 4800, height: 3000}), grown);
    assert.deepEqual(size(grown), grown);
    // A window with a large minimum size still fits.
    assert.equal(size(base, {width: 6000, height: 1000}).width, 6000);
    assert.equal(size(base, {width: 9000, height: 1000}).width, 8192);
});

test('a window dropped in the row swaps when it came from a slot and pushes when it floated', () => {
    // main, sides, slot, from -> row; x is the dropped window. predict.rs has the same table.
    const cases = [
        ['m', 'abc', 0, null, 'x|mabc'],
        ['', 'abc', 0, null, 'x|abc'],
        ['m', 'abc', 1, null, 'm|xabc'],
        ['m', 'abc', 3, null, 'm|abxc'],
        ['', 'ab', 2, null, '|axb'],
        ['m', 'ab', -1, null, 'm|abx'],
        ['', 'abc', 2, 0, 'b|axc'],
        ['', 'ab', -1, 0, '|abx'],
        ['', 'ab', null, 0, 'x|ab'],
        ['n', 'ab', 1, 0, 'n|xab'],
        ['m', 'abc', 0, 2, 'x|ambc'],
        ['', 'abc', 0, 2, 'x|abc'],
        ['m', 'abc', 1, 2, 'm|xabc'],
        ['m', 'abc', 2, 2, 'm|abxc'],
        ['m', 'abc', 3, 2, 'm|acbx'],
        ['m', 'abc', -1, 2, 'm|abcx'],
        ['m', 'abc', null, 2, 'm|axbc'],
        ['m', 'a', null, 4, 'm|ax'],
    ];
    for (const [main, sides, slot, from, want] of cases) {
        const row = dropInRow(main || null, [...sides], 'x', slot, from);
        assert.equal(`${row.main ?? ''}|${row.sides.join('')}`, want, `${main}|${sides} slot ${slot} from ${from}`);
    }
});
