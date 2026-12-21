// One PipeWire stream per window shown in VR (Mutter ScreenCast, RecordWindow). A stream shows
// its window whatever covers it, and goes on while the overview has the windows unmapped.

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

const SC = 'org.gnome.Mutter.ScreenCast';
const SC_PATH = '/org/gnome/Mutter/ScreenCast';
const TIMEOUT_MS = 3000;

export class WindowStreams {
    // `changed`: a stream became ready, failed or ended.
    constructor(changed, log) {
        this._changed = changed;
        this._log = log;
        this._streams = new Map(); // MetaWindow -> {node, failed, session, subscriptions}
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

    // The window's PipeWire node; 0 while it starts or if it failed.
    node(w) {
        this._wanted.add(w);
        let s = this._streams.get(w);
        if (!s) {
            s = {node: 0, failed: false, session: null, subscriptions: []};
            this._streams.set(w, s);
            this._start(w, s).catch(e => {
                this._log(`no stream for window ${w.get_id()}: ${e.message}`);
                this._fail(w, s);
            });
        }
        return s.node;
    }

    refused(w) {
        const failed = this._streams.get(w)?.failed ?? false;
        if (failed)
            this._wanted.add(w);
        return failed;
    }

    // The stream, the window's frame in it, and the area it shows (the frame and its shadow).
    capture(w) {
        const node = this._streams.get(w)?.node;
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
                this._changed();
            }));
        await call(session, `${SC}.Session`, 'Start', null);
    }

    _fail(w, s) {
        this._stopSession(s);
        if (this._streams.get(w) !== s)
            return;
        s.failed = true;
        s.node = 0;
        this._changed();
    }

    _stop(w) {
        const s = this._streams.get(w);
        this._streams.delete(w);
        this._stopSession(s);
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
