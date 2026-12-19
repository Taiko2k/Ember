import assert from 'node:assert/strict';
import {test} from 'node:test';
import {captureRect} from '../ember@ember.local/windowLayout.js';

const monitor = {x: -2400, y: 100, width: 2400, height: 1080};
const main = {x: -2384, y: 116, width: 1176, height: 1048};
const side = {...main, x: -1192};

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
