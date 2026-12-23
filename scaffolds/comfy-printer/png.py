"""Finds the workflow ComfyUI stores in the text chunks of a PNG.

Only chunk headers and the wanted text are read, never the picture data, so it
is fast for large files. Written from the PNG specification (W3C).
"""

import json
import os
import stat
import struct
import time
import zlib

SIGNATURE = b"\x89PNG\r\n\x1a\n"
MAX_TEXT = 4 * 1024 * 1024
MAX_CHUNKS = 50_000
MAX_SECONDS = 0.35
TEXT_CHUNKS = (b"tEXt", b"zTXt", b"iTXt")


class PngError(Exception):
    """The file isn't a PNG with a usable workflow. The text is for the user."""


def _inflate(data):
    inflater = zlib.decompressobj()
    out = inflater.decompress(data, MAX_TEXT)
    if inflater.unconsumed_tail:
        raise PngError("The workflow in this picture is too large.")
    return out


def _text(kind, data):
    """The text of a chunk whose keyword has been cut off already."""
    if kind == b"tEXt":
        return data.decode("latin-1")
    if kind == b"zTXt":
        if data[:1] != b"\0":
            raise PngError("The workflow in this picture is damaged.")
        return _inflate(data[1:]).decode("latin-1")
    # iTXt: compression flag, method, language\0, translated keyword\0, text
    flag = data[:1]
    parts = data[2:].split(b"\0", 2)
    if len(parts) != 3:
        raise PngError("The workflow in this picture is damaged.")
    body = _inflate(parts[2]) if flag == b"\x01" else parts[2]
    return body.decode("utf-8")


def read_text(path, keyword="prompt"):
    """The text stored under `keyword`, or None if there is none."""
    # Non-blocking, so that a pipe with a .png name can't hold this up.
    fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_CLOEXEC)
    with os.fdopen(fd, "rb") as file:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or file.read(8) != SIGNATURE:
            raise PngError("This is not a PNG picture.")
        wanted = keyword.encode("latin-1") + b"\0"
        deadline = time.monotonic() + MAX_SECONDS
        for _ in range(MAX_CHUNKS):
            head = file.read(8)
            if len(head) < 8 or time.monotonic() > deadline:
                return None
            length, kind = struct.unpack(">I4s", head)
            if kind == b"IEND":
                return None
            after = file.tell() + length + 4
            if after > info.st_size:
                return None
            if kind in TEXT_CHUNKS and length > len(wanted):
                if file.read(len(wanted)) == wanted:
                    if length > MAX_TEXT:
                        raise PngError("The workflow in this picture is too large.")
                    data = file.read(length - len(wanted))
                    crc = file.read(4)
                    if zlib.crc32(kind + wanted + data) != int.from_bytes(crc, "big"):
                        raise PngError("The workflow in this picture is damaged.")
                    return _text(kind, data)
            file.seek(after)
    return None


def read_workflow(path):
    """The workflow in ComfyUI's API format, as parsed JSON (not checked yet)."""
    try:
        text = read_text(path)
        if text is None:
            raise PngError("This picture has no ComfyUI workflow in it.")
        # A number JSON doesn't have (NaN) is of no use in a workflow.
        return json.loads(text, parse_constant=lambda _: None)
    except (OSError, ValueError, RecursionError, zlib.error) as error:
        raise PngError("The workflow in this picture can't be read.") from error
