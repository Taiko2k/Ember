import assert from 'node:assert/strict';
import {test} from 'node:test';
import {captureDimension, captureRect, captureSize, cropFailure, desktopRestoreRect, desktopSize, fitsMonitor, packTiles} from '../ember@ember.local/windowLayout.js';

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

const monitor = {x: -2400, y: 100, width: 2400, height: 1080};
const main = {x: -2384, y: 116, width: 1176, height: 1048};
const side = {...main, x: -1192};

test('full-size tiles grow the capture and wrap without shrinking at the width limit', () => {
    const size = {width: 1510, height: 838};
    const two = packTiles([size, size], 13, 8192 / 2.5, size.height);
    assert.deepEqual(two, {
        rects: [{x: 13, y: 13, ...size}, {x: 1536, y: 13, ...size}],
        width: 3059, height: 864,
    });
    const three = packTiles([size, size, size], 13, 8192 / 2.5, size.height);
    assert.deepEqual(three, {
        rects: [...two.rects, {x: 13, y: 864, ...size}],
        width: 3059, height: 1715,
    });
    const oldMonitor = {x: 0, y: 0, width: two.width, height: two.height};
    const resizedMonitor = {...oldMonitor, height: three.height};
    assert.equal(fitsMonitor(three.rects[2], oldMonitor), false);
    assert.equal(fitsMonitor(three.rects[2], resizedMonitor), true);
});

test('a late client resize cannot grow the crop into the next tile', () => {
    const oversized = {...main, width: 1888, height: 1440};
    assert.deepEqual(captureRect(main, oversized, monitor, [side]), main);
    assert.equal(captureRect(side, side, monitor, [oversized]), null);
    assert.deepEqual(captureRect(side, side, monitor, [main]), side);
});

test('a departing window blocks the incoming crop until it clears', () => {
    assert.equal(captureRect(main, main, monitor, [main, side]), null);
    assert.equal(captureRect(main, {...main, x: main.x + 500}, monitor, []), null);
    assert.deepEqual(captureRect(main, main, monitor, [side]), main);
});

test('client increments are clipped and off-monitor slots stay hidden', () => {
    const smaller = {...main, width: main.width - 5};
    assert.deepEqual(captureRect(main, smaller, monitor, [side]), smaller);
    assert.equal(captureRect(side, side, {...monitor, width: 1920}, []), null);
});

test('the capture starts with room for two windows and only grows', () => {
    const base = {width: 3840, height: 2160};
    const one = {width: 3840, height: 2160};
    const start = captureSize(base, null, one, 8192);
    assert.deepEqual(start, {width: 7680, height: 2160});
    // Raising and lowering a second window asks for nothing new.
    assert.deepEqual(captureSize(base, start, {width: 3059 * 2.5, height: 2160}, 8192), start);
    assert.deepEqual(captureSize(base, start, one, 8192), start);
    const grown = captureSize(base, start, {width: 3059 * 2.5, height: 1715 * 2.5}, 8192);
    assert.deepEqual(grown, {width: 7680, height: 4320});
    assert.deepEqual(captureSize(base, grown, one, 8192), grown);
    assert.deepEqual(captureSize({width: 5120, height: 2880}, null, one, 8192), {width: 8192, height: 2880});
});

test('a blocked crop says whether the window is covered or misplaced', () => {
    assert.equal(cropFailure(main, main, monitor), 'covered');
    assert.equal(cropFailure(main, side, monitor), 'misplaced');
});
