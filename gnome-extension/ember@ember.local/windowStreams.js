// One PipeWire stream per window shown in VR (Mutter ScreenCast, RecordWindow). A stream shows
// its window whatever covers it, and goes on while the overview has the windows unmapped.

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

const SC = 'org.gnome.Mutter.ScreenCast';
const SC_PATH = '/org/gnome/Mutter/ScreenCast';
const TIMEOUT_MS = 3000;

// The most px a window's stream can show: clients draw at up to the next whole scale.
function roomOf(mon) {
    const scale = Math.ceil(mon.scale);
    return {width: mon.width * scale, height: mon.height * scale};
}

export class WindowStreams {
    // `changed`: a stream became ready, failed or ended.
    constructor(changed, log) {
        this._changed = changed;
        this._log = log;
        this._streams = new Map(); // MetaWindow -> {node, failed, session, subscriptions, room, old}
        this._wanted = new Set();
    }

    // Between begin and end, `node` names the windows that need a stream; end stops the rest.
    begin() {
        this._wanted.clear();
    }

    end() {
        for (const w of [...this._streams.keys()]) {
            if (!this._wanted.has(w))
                this._stop(w);
        }
    }

    // The window's PipeWire node; 0 while it starts or if it failed. `mon`: the monitor it is on.
    // GNOME fixes the size of a stream's buffers when it starts, by the monitor, and cuts off what
    // doesn't fit. A window that outgrew them gets a new stream; the old one goes on until then.
    node(w, mon) {
        this._wanted.add(w);
        const s = this._streams.get(w);
        if (!s || (s.node && !s.old && this._outgrown(w, s, mon)))
            this._begin(w, roomOf(mon), s ?? null);
        const now = this._streams.get(w);
        return now.node || (now.old?.node ?? 0);
    }

    _begin(w, room, old) {
        const s = {node: 0, failed: false, session: null, subscriptions: [], room, old};
        this._streams.set(w, s);
        this._start(w, s).catch(e => {
            this._log(`no stream for window ${w.get_id()}: ${e.message}`);
            this._fail(w, s);
        });
    }

    _outgrown(w, s, mon) {
        const [frame, buffer, now] = [w.get_frame_rect(), w.get_buffer_rect(), roomOf(mon)];
        const scale = Math.ceil(mon.scale);
        const [right, bottom] = [frame.x - buffer.x + frame.width, frame.y - buffer.y + frame.height];
        return (right * scale > s.room.width && now.width > s.room.width) ||
            (bottom * scale > s.room.height && now.height > s.room.height);
    }

    refused(w) {
        const failed = this._streams.get(w)?.failed ?? false;
        if (failed)
            this._wanted.add(w);
        return failed;
    }

    // The stream, the window's frame in it, and the area it shows (the frame and its shadow).
    capture(w) {
        const s = this._streams.get(w);
        const node = s?.node || s?.old?.node;
        if (!node)
            return null;
        const [frame, buffer] = [w.get_frame_rect(), w.get_buffer_rect()];
        return {node, x: frame.x - buffer.x, y: frame.y - buffer.y, width: buffer.width, height: buffer.height};
    }

    // Lets a failed stream be started again.
    retry(w) {
        if (this._streams.get(w)?.failed)
            this._stop(w);
    }

    stopAll() {
        this._wanted.clear();
        this.end();
    }

    async _start(w, s) {
        const conn = Gio.DBus.session;
        const call = (path, iface, method, args, reply = null) =>
            conn.call(SC, path, iface, method, args, reply, Gio.DBusCallFlags.NONE, TIMEOUT_MS, null);
        const path = new GLib.VariantType('(o)');
        const [session] = (await call(SC_PATH, SC, 'CreateSession', new GLib.Variant('(a{sv})', [{}]), path)).deepUnpack();
        s.session = session;
        if (this._streams.get(w) !== s) {
            this._stopSession(s);
            return;
        }
        s.subscriptions.push(conn.signal_subscribe(SC, `${SC}.Session`, 'Closed', session, null,
            Gio.DBusSignalFlags.NONE, () => {
                s.session = null;
                this._fail(w, s);
            }));
        const [stream] = (await call(session, `${SC}.Session`, 'RecordWindow', new GLib.Variant('(a{sv})', [{
            'window-id': new GLib.Variant('t', w.get_id()),
            // Hidden: the laser marks the point in VR.
            'cursor-mode': new GLib.Variant('u', 0),
        }]), path)).deepUnpack();
        if (this._streams.get(w) !== s) {
            this._stopSession(s);
            return;
        }
        s.subscriptions.push(conn.signal_subscribe(SC, `${SC}.Stream`, 'PipeWireStreamAdded', stream, null,
            Gio.DBusSignalFlags.NONE, (_c, _s, _p, _i, _n, params) => {
                if (this._streams.get(w) !== s || s.failed)
                    return;
                [s.node] = params.deepUnpack();
                if (s.old) {
                    this._stopSession(s.old);
                    s.old = null;
                }
                this._changed();
            }));
        await call(session, `${SC}.Session`, 'Start', null);
    }

    _fail(w, s) {
        this._stopSession(s);
        const now = this._streams.get(w);
        if (now?.old === s)
            now.old = null;
        if (now !== s)
            return;
        if (s.old) {
            // Better a cut picture than none; don't try again.
            s.old.room = {width: Infinity, height: Infinity};
            this._streams.set(w, s.old);
            this._changed();
            return;
        }
        s.failed = true;
        s.node = 0;
        this._changed();
    }

    _stop(w) {
        const s = this._streams.get(w);
        this._streams.delete(w);
        this._stopSession(s);
        if (s.old)
            this._stopSession(s.old);
    }

    _stopSession(s) {
        for (const id of s.subscriptions)
            Gio.DBus.session.signal_unsubscribe(id);
        s.subscriptions = [];
        if (s.session) {
            Gio.DBus.session.call(SC, s.session, `${SC}.Session`, 'Stop', null, null,
                Gio.DBusCallFlags.NONE, TIMEOUT_MS, null).catch(() => {});
        }
        s.session = null;
    }
}
