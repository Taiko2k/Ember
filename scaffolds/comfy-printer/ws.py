"""A small WebSocket client (RFC 6455), as much of it as the printer needs.

Text messages are returned as strings and binary ones (ComfyUI's previews) as bytes;
large binary ones are thrown away as they arrive. A receive that times out loses nothing.
"""

import base64
import hashlib
import os
import socket
import ssl
import struct
import time

MAX_TEXT = 4 * 1024 * 1024
MAX_BINARY = 64 * 1024 * 1024
MAX_KEPT = 1024 * 1024       # of a binary message
GUID = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
CONTINUATION, TEXT, BINARY, CLOSE, PING, PONG = 0, 1, 2, 8, 9, 10


class WsError(OSError):
    pass


class WebSocket:
    def __init__(self, host, port, path, secure=False, timeout=5.0):
        self.buffer = bytearray()
        self.kind = None       # opcode of the message being received
        self.parts = bytearray()
        self.binary_size = 0
        self.skip = 0          # bytes of a binary frame still to throw away
        self.final = True
        self.sock = socket.create_connection((host, port), timeout)
        try:
            if secure:
                context = ssl.create_default_context()
                self.sock = context.wrap_socket(self.sock, server_hostname=host)
            self._handshake(host, port, path, time.monotonic() + timeout)
        except BaseException:
            self.sock.close()
            raise

    def _handshake(self, host, port, path, deadline):
        key = base64.b64encode(os.urandom(16))
        name = f"[{host}]" if ":" in host else host
        self.sock.sendall(
            f"GET {path} HTTP/1.1\r\nHost: {name}:{port}\r\nUpgrade: websocket\r\n"
            f"Connection: Upgrade\r\nSec-WebSocket-Key: {key.decode()}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n".encode("ascii")
        )
        while b"\r\n\r\n" not in self.buffer:
            if len(self.buffer) > 32768 or not self._fill(deadline):
                raise WsError("no WebSocket handshake")
        head, _, rest = bytes(self.buffer).partition(b"\r\n\r\n")
        self.buffer = bytearray(rest)
        lines = head.split(b"\r\n")
        headers = {}
        for line in lines[1:]:
            name, _, value = line.partition(b":")
            headers[name.strip().lower()] = value.strip()
        expected = base64.b64encode(hashlib.sha1(key + GUID).digest())
        status = lines[0].split()
        if (
            len(status) < 2
            or status[1] != b"101"
            or headers.get(b"upgrade", b"").lower() != b"websocket"
            or b"upgrade" not in headers.get(b"connection", b"").lower()
            or headers.get(b"sec-websocket-accept") != expected
        ):
            raise WsError("the WebSocket was refused")

    def _fill(self, deadline):
        """Reads some more. False when the time is up."""
        left = deadline - time.monotonic()
        if left <= 0:
            return False
        self.sock.settimeout(left)
        try:
            data = self.sock.recv(65536)
        except (TimeoutError, ssl.SSLWantReadError):
            return False
        if not data:
            raise WsError("the WebSocket was closed")
        self.buffer += data
        return True

    def _send(self, opcode, payload=b""):
        mask = os.urandom(4)
        body = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        # Only control frames are ever sent, so the length fits in 7 bits.
        self.sock.settimeout(5)
        self.sock.sendall(bytes((0x80 | opcode, 0x80 | len(payload))) + mask + body)

    def receive(self, timeout):
        """The next message, or None after `timeout` seconds."""
        deadline = time.monotonic() + timeout
        while True:
            message = self._step()
            if message is not None:
                return message
            if self._need_more and not self._fill(deadline):
                return None

    def _step(self):
        """Uses up one frame from the buffer. Sets `_need_more` if it can't."""
        self._need_more = True
        if self.skip:
            cut = min(self.skip, len(self.buffer))
            del self.buffer[:cut]
            self.skip -= cut
            if self.skip:
                return None
            if self.final:
                self.kind = None
        if len(self.buffer) < 2:
            return None
        first, second = self.buffer[0], self.buffer[1]
        opcode, final, length, start = first & 15, bool(first & 128), second & 127, 2
        if first & 0x70 or second & 0x80:
            raise WsError("a broken WebSocket frame")
        if length == 126:
            if len(self.buffer) < 4:
                return None
            length, start = struct.unpack_from(">H", self.buffer, 2)[0], 4
        elif length == 127:
            if len(self.buffer) < 10:
                return None
            length, start = struct.unpack_from(">Q", self.buffer, 2)[0], 10

        if opcode >= 8:
            if length > 125 or not final:
                raise WsError("a broken WebSocket frame")
        elif opcode == CONTINUATION:
            if self.kind is None:
                raise WsError("a broken WebSocket frame")
        elif opcode in (TEXT, BINARY) and self.kind is None:
            self.kind, self.parts, self.binary_size = opcode, bytearray(), 0
        else:
            raise WsError("a broken WebSocket frame")

        if opcode < 8 and self.kind == BINARY and self.binary_size + length > MAX_KEPT:
            self.binary_size += length
            if self.binary_size > MAX_BINARY:
                raise WsError("a WebSocket message that is too large")
            del self.buffer[:start]
            self.skip, self.final, self._need_more = length, final, False
            if not length and final:
                self.kind = None
            return None
        if opcode < 8 and len(self.parts) + length > MAX_TEXT:
            raise WsError("a WebSocket message that is too large")
        if len(self.buffer) < start + length:
            if opcode in (TEXT, BINARY):
                self.kind = None   # the frame is looked at again once all of it is here
            return None
        payload = bytes(self.buffer[start:start + length])
        del self.buffer[:start + length]
        self._need_more = False

        if opcode == PING:
            self._send(PONG, payload)
        elif opcode == CLOSE:
            raise WsError("the WebSocket was closed")
        elif opcode < 8:
            self.parts += payload
            self.binary_size += length
            if final:
                kind, self.kind = self.kind, None
                return bytes(self.parts) if kind == BINARY else self.parts.decode("utf-8", "replace")
        return None

    def close(self):
        try:
            self._send(CLOSE, struct.pack(">H", 1000))
        except OSError:
            pass
        self.sock.close()
