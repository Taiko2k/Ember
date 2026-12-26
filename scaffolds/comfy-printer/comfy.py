"""Talks to one ComfyUI server: HTTP, the live messages, and following jobs.

Written from the server routes, server messages and API examples pages of
docs.comfy.org. Nothing the server says is trusted: sizes are limited, and names
from it are only ever sent back to it.
"""

import http.client
import json
import re
import socket
import threading
import time
import urllib.parse
import uuid

from models import LOADERS, split
from ws import WebSocket

MAX_JSON = 64 * 1024 * 1024
MAX_PICTURE = 256 * 1024 * 1024
MAX_PICTURES = 16
LOST_REFUSED = 6     # seconds without any connection before a job is given up
LOST_SILENT = 60     # the same when it accepts connections but doesn't answer
LOOK_LIVE = 2.0      # seconds between looks at the queue while messages arrive
LOOK_ALONE = 1.0     # and without them
FORMATS = ((b"\x89PNG\r\n\x1a\n", ".png"), (b"\xff\xd8\xff", ".jpg"), (b"RIFF", ".webp"))


class ComfyError(Exception):
    """`text` is for the user, `detail` for the agent."""

    def __init__(self, text, detail="", refused=False):
        super().__init__(text)
        self.text, self.detail, self.refused = text, detail, refused
        self.inputs = []     # the printer's inputs that are missing, if that is why


def parse_address(typed):
    """(scheme, host, port) of an address the user typed."""
    typed = typed.strip()
    if "://" not in typed:
        typed = "http://" + typed
    try:
        parts = urllib.parse.urlsplit(typed)
        host, port = parts.hostname, parts.port
    except ValueError:
        host = None
    if (
        not host or parts.scheme not in ("http", "https") or parts.username is not None
        or parts.path not in ("", "/") or parts.query or parts.fragment
        or not re.fullmatch(r"[A-Za-z0-9._:\-]+", host)
    ):
        raise ValueError("That is not an address like http://127.0.0.1:8188")
    return parts.scheme, host, port or (443 if parts.scheme == "https" else 8188)


def is_local(host):
    return host == "localhost" or host == "::1" or host.startswith("127.")


class Job:
    """What the server knows a job by. The app adds the rest."""

    def __init__(self, on_progress, on_done):
        self.prompt_id = str(uuid.uuid4())
        self.on_progress = on_progress   # (fraction or None, text, how the picture looks so far)
        self.on_done = on_done           # (history entry or None, ComfyError or None)
        self.missing_since = None
        self.sampling = False
        self.step = (None, "")           # the last progress while sampling
        self.loads = {}                  # the bytes of the model files that each node loads
        self.bytes_read = None           # says how much ComfyUI has read from the disk, if that is known
        self.to_read = self.read_before = 0
        self.loaded = 0.0

    def load(self, ready):
        """Models are loaded from now on, except those of the nodes that are `ready` already."""
        self.to_read = sum(size for node, size in self.loads.items() if node not in ready)
        self.read_before = self.bytes_read() if self.to_read and self.bytes_read else None

    def loading(self):
        """ComfyUI doesn't say how far it is with loading, so it goes by what it has read. If that is
        nothing, the files are in memory, or it can't be told."""
        read = self.bytes_read() if self.to_read and self.read_before is not None else None
        if read is not None:
            # Reading isn't quite all of it.
            self.loaded = max(self.loaded, min(round((read - self.read_before) / self.to_read, 2), 0.99))
        return self.loaded or None, "Loading the model"


class Server:
    def __init__(self, address):
        self.scheme, self.host, self.port = parse_address(address)
        name = f"[{self.host}]" if ":" in self.host else self.host
        self.address = f"{self.scheme}://{name}:{self.port}"
        self.client_id = uuid.uuid4().hex
        self.jobs = {}
        self.changed = threading.Condition()
        self.watching = False

    # HTTP

    def request(self, method, path, body=None, limit=MAX_JSON, seconds=30, sink=None):
        """(status, bytes). With `sink`, a good answer is written there instead.

        http.client follows no redirects and uses no proxy, so this only ever
        talks to the address the user chose.
        """
        kind = http.client.HTTPSConnection if self.scheme == "https" else http.client.HTTPConnection
        link = kind(self.host, self.port, timeout=min(seconds, 10))
        deadline = time.monotonic() + seconds
        try:
            data = None if body is None else json.dumps(body, allow_nan=False).encode()
            headers = {"Content-Type": "application/json"} if data is not None else {}
            link.request(method, path, data, headers)
            answer = link.getresponse()
            received, size = bytearray(), 0
            while piece := answer.read1(65536):
                size += len(piece)
                if size > limit:
                    raise ComfyError("ComfyUI sent more than this printer accepts.", path)
                if time.monotonic() > deadline:
                    raise TimeoutError("too slow")
                if sink and answer.status == 200:
                    sink(piece)
                else:
                    received += piece
            if answer.length:   # it said there would be more
                raise ConnectionError("the answer was cut off")
            return answer.status, bytes(received)
        except (ConnectionRefusedError, socket.gaierror) as error:
            raise ComfyError("ComfyUI doesn't answer.", str(error), refused=True) from error
        except (OSError, http.client.HTTPException) as error:
            raise ComfyError("ComfyUI doesn't answer.", repr(error)) from error
        finally:
            link.close()

    def get(self, path, seconds=30):
        """Parsed JSON, or None if the server has no such thing."""
        status, data = self.request("GET", path, seconds=seconds)
        if status == 404:
            return None
        if status != 200:
            raise ComfyError(f"ComfyUI answered with error {status}.", _printable(data, 2000))
        return _parse(data)

    def is_comfy(self, seconds=3):
        try:
            stats = self.get("/system_stats", seconds)
        except ComfyError:
            return False
        return isinstance(stats, dict) and "system" in stats and "devices" in stats

    def arguments(self):
        """What it was started with, if it says so."""
        try:
            system = self.get("/system_stats", 3).get("system")
            words = system.get("argv")
        except (ComfyError, AttributeError):
            return []
        return [w for w in words if isinstance(w, str)] if isinstance(words, list) else []

    # What it has

    def node_type(self, name):
        """The description of a node type, or None if the server lacks it."""
        found = self.get("/object_info/" + urllib.parse.quote(name, safe=""))
        found = found.get(name) if isinstance(found, dict) else None
        return found if isinstance(found, dict) else None

    def choices(self, node, name):
        """The files a loader node can load."""
        try:
            entry = self.node_type(node)["input"]["required"][name]
        except (KeyError, TypeError):
            return []
        return [n for n in options_of(entry) or () if isinstance(n, str) and 0 < len(n) < 500][:2000]

    def models(self):
        """The models it can load, by folder and name."""
        return [f"{folder}/{name}" for folder, (node, field) in LOADERS.items()
                for name in self.choices(node, field)]

    def sizes(self, folder):
        """The sizes of the files in one of its model folders, by name. Older servers don't say."""
        try:
            listed = self.get("/experiment/models/" + folder, seconds=5)
        except ComfyError:
            return {}
        return {f["name"]: f["size"] for f in listed if isinstance(f, dict)
                and isinstance(f.get("name"), str) and type(f.get("size")) in (int, float)
                and 0 < f["size"] < 2**44} if isinstance(listed, list) else {}

    def free(self):
        """Has it take its models off the graphics card, once it is done with what it does."""
        self.request("POST", "/free", {"unload_models": True, "free_memory": True}, seconds=5)

    def architecture(self, model):
        """What the model file says it is. Often nothing."""
        folder, name = split(model)
        query = urllib.parse.urlencode({"filename": name})
        try:
            data = self.get(f"/view_metadata/{folder}?{query}", seconds=5)
        except ComfyError:
            return None
        found = data.get("modelspec.architecture") if isinstance(data, dict) else None
        return found if isinstance(found, str) else None

    # Jobs

    def submit(self, job, graph):
        """Puts the job in the queue and follows it from then on."""
        with self.changed:
            self.jobs[job.prompt_id] = job   # first, so that no message is missed
        try:
            status, data = self.request("POST", "/prompt", {
                "prompt": graph, "client_id": self.client_id, "prompt_id": job.prompt_id,
                # Only for this job, whatever is set in ComfyUI. It costs next to nothing and needs no
                # model; servers that don't know it ignore it.
                "extra_data": {"preview_method": "latent2rgb"},
            })
            answer = _parse(data)
            if status != 200 or not isinstance(answer, dict):
                raise _refusal(graph, answer, status, data)
        except BaseException:
            self.forget(job)
            raise
        given = answer.get("prompt_id")
        with self.changed:
            # Older servers choose the id themselves.
            if isinstance(given, str) and re.fullmatch(r"[\w\-]{1,100}", given):
                if self.jobs.pop(job.prompt_id, None):
                    job.prompt_id = given
                    self.jobs[given] = job
            if not self.watching:
                self.watching = True
                threading.Thread(target=self._watch, daemon=True).start()

    def forget(self, job):
        with self.changed:
            return self.jobs.pop(job.prompt_id, None) is not None

    def queue(self, seconds=30):
        """(ids running, ids waiting, in the order they will run)."""
        data = self.get("/queue", seconds)
        lists = []
        for name in ("queue_running", "queue_pending"):
            items = data.get(name) if isinstance(data, dict) else None
            if not isinstance(items, list):
                raise ComfyError("ComfyUI's queue can't be read.")
            items = [i for i in items if isinstance(i, list) and len(i) > 1
                     and isinstance(i[0], (int, float)) and isinstance(i[1], str)]
            lists.append([i[1] for i in sorted(items, key=lambda i: i[0])])
        return lists

    def cancel(self, prompt_id, seconds=10):
        """Takes our own job out of the queue, or stops it if it is running now."""
        self.request("POST", "/queue", {"delete": [prompt_id]}, seconds=seconds)
        running, _ = self.queue(seconds)
        if prompt_id in running:
            # Servers since 0.3.57 stop only this job. Older ones ignore the id and
            # stop whatever runs, which the look at the queue just now showed is ours.
            self.request("POST", "/interrupt", {"prompt_id": prompt_id}, seconds=seconds)

    def _watch(self):
        """Follows the jobs until there are none left."""
        live, next_try, next_look, silent_since = None, 0.0, 0.0, None
        while True:
            with self.changed:
                if not self.jobs:
                    self.watching = False
                    break
            now = time.monotonic()
            if live is None and now >= next_try:
                try:
                    path = "/ws?clientId=" + self.client_id
                    live = WebSocket(self.host, self.port, path, self.scheme == "https")
                    next_look = 0.0
                except (OSError, ValueError):
                    next_try = now + 5
            if now >= next_look:
                try:
                    self._look()
                    silent_since = None
                except ComfyError as error:
                    silent_since = silent_since or now
                    if now - silent_since > (LOST_REFUSED if error.refused else LOST_SILENT):
                        self._lose(error)
                        continue
                next_look = time.monotonic() + (LOOK_LIVE if live else LOOK_ALONE)
            with self.changed:
                loading = [j for j in self.jobs.values() if j.to_read and not j.sampling]
            for job in loading:
                job.on_progress(*job.loading())
            wait = max(0.02, min(next_look - time.monotonic(), 0.5))
            if live is None:
                time.sleep(wait)
                continue
            try:
                message = live.receive(wait)
                if isinstance(message, bytes):
                    self._see(message)
                elif message is not None and self._hear(message):
                    next_look = 0.0
            except (OSError, ValueError):
                live.close()
                live, next_try, next_look = None, time.monotonic() + 1, 0.0
        if live:
            live.close()

    def _lose(self, error):
        with self.changed:
            jobs = list(self.jobs.values())
        for job in jobs:
            self._finish(job, None, ComfyError("ComfyUI stopped answering.", error.detail))

    def _finish(self, job, entry, error):
        if self.forget(job):
            # Fetching a picture takes a while and must not hold up the others.
            threading.Thread(target=job.on_done, args=(entry, error), daemon=True).start()

    def _look(self):
        """Compares our jobs with the queue and the history."""
        with self.changed:
            jobs = list(self.jobs.values())
        running, waiting = self.queue()
        for job in jobs:
            if job.prompt_id in running:
                job.missing_since = None
                if not job.sampling:
                    job.on_progress(*job.loading())
            elif job.prompt_id in waiting:
                job.missing_since = None
                ahead = len(running) + waiting.index(job.prompt_id)
                job.on_progress(None, "Next in the queue" if ahead <= 1
                                else f"{ahead} pictures ahead in the queue")
            else:
                history = self.get("/history/" + urllib.parse.quote(job.prompt_id, safe=""))
                entry = history.get(job.prompt_id) if isinstance(history, dict) else None
                if isinstance(entry, dict):
                    self._finish(job, entry, _failure(entry))
                    continue
                # A job may be between the two for a moment.
                now = time.monotonic()
                job.missing_since = job.missing_since or now
                if now - job.missing_since > 4:
                    self._finish(job, None, ComfyError(
                        "ComfyUI no longer has this picture in its queue."))

    def _see(self, message):
        """A preview: a 1, the format, and then the picture. It doesn't say which job it is of, but
        only one is at work at a time, and only those of our own are sent here."""
        if len(message) < 16 or message[:4] != b"\0\0\0\1":
            return
        start = {b"\0\0\0\1": b"\xff\xd8\xff", b"\0\0\0\2": b"\x89PNG"}.get(message[4:8])
        if start is None or not message.startswith(start, 8):
            return
        with self.changed:
            job = next((j for j in self.jobs.values() if j.sampling), None)
        if job is not None:
            job.on_progress(*job.step, message[8:])

    def _hear(self, message):
        """Handles a live message. True if the queue should be looked at now."""
        try:
            message = json.loads(message)
        except (ValueError, RecursionError):
            return False
        data = message.get("data") if isinstance(message, dict) else None
        if not isinstance(data, dict):
            return False
        kind = message.get("type")
        if kind == "status":
            return True
        prompt_id = data.get("prompt_id")
        with self.changed:
            job = self.jobs.get(prompt_id) if isinstance(prompt_id, str) else None
        if job is None:
            return False
        if kind == "progress":
            value, top = data.get("value"), data.get("max")
            if type(value) in (int, float) and type(top) in (int, float) and 0 < top < 1e9:
                value = min(max(value, 0), top)
                job.sampling = True
                job.step = (value / top, f"Step {value:.0f} of {top:.0f}")
                job.on_progress(*job.step)
        elif kind == "execution_start":
            job.on_progress(None, "Loading the model")
        elif kind == "execution_cached":
            ready = data.get("nodes")
            job.load({str(n) for n in ready} if isinstance(ready, list) else set())
        elif kind == "execution_error":
            self._finish(job, None, _node_error(data))
        elif kind == "execution_interrupted":
            self._finish(job, None, ComfyError("This picture was stopped in ComfyUI."))
        elif kind == "execution_success" or (kind == "executing" and data.get("node") is None):
            return True
        return False

    # Pictures

    @staticmethod
    def pictures(entry):
        """What to ask /view for: the saved pictures of a finished job."""
        found = []
        outputs = entry.get("outputs")
        for output in outputs.values() if isinstance(outputs, dict) else ():
            images = output.get("images") if isinstance(output, dict) else None
            for image in images if isinstance(images, list) else ():
                if isinstance(image, dict) and isinstance(image.get("filename"), str):
                    query = {k: image.get(k, "") for k in ("filename", "subfolder", "type")}
                    if all(isinstance(v, str) and len(v) < 1000 for v in query.values()):
                        found.append(query)
        saved = [q for q in found if q["type"] == "output"]
        return (saved or found)[:MAX_PICTURES]

    def fetch(self, query, file):
        """Writes a picture, unchanged, to an open file. Returns its ending."""
        head = bytearray()

        def write(piece):
            if len(head) < 12:
                head.extend(piece[:12])
            file.write(piece)

        path = "/view?" + urllib.parse.urlencode(query)
        status, data = self.request("GET", path, limit=MAX_PICTURE, seconds=120, sink=write)
        if status != 200:
            raise ComfyError("ComfyUI didn't hand over the picture.",
                             f"error {status}: {_printable(data, 500)}")
        for start, ending in FORMATS:
            if head.startswith(start) and (ending != ".webp" or head[8:12] == b"WEBP"):
                return ending
        raise ComfyError("ComfyUI handed over something that is not a picture.")


def options_of(entry):
    """The values an input can have, or None if it isn't a list to choose from.

    Either [[values]] or, in newer servers, ["COMBO", {"options": [values]}].
    """
    if not isinstance(entry, list) or not entry:
        return None
    if isinstance(entry[0], list):
        return entry[0]
    found = entry[1].get("options") if len(entry) > 1 and isinstance(entry[1], dict) else None
    return found if isinstance(found, list) else None


def _printable(data, limit):
    return data[:limit].decode("utf-8", "replace")


def _parse(data):
    try:
        return json.loads(data)
    except (ValueError, RecursionError) as error:
        raise ComfyError("ComfyUI's answer can't be read.", _printable(data, 500)) from error


def _text(value, limit=300):
    return " ".join(value.split())[:limit] if isinstance(value, str) else ""


def _failure(entry):
    """The error in a history entry, or None if the job went well."""
    status = entry.get("status")
    if not isinstance(status, dict):
        return None
    messages = status.get("messages")
    for message in messages if isinstance(messages, list) else ():
        if isinstance(message, list) and len(message) == 2 and isinstance(message[1], dict):
            if message[0] == "execution_error":
                return _node_error(message[1])
            if message[0] == "execution_interrupted":
                return ComfyError("This picture was stopped in ComfyUI.")
    if status.get("status_str") == "error":
        return ComfyError("ComfyUI couldn't make this picture.", json.dumps(status)[:4000])
    return None


def _node_error(data):
    """A failure while running, said so that it helps."""
    node, message = _text(data.get("node_type")), _text(data.get("exception_message"))
    trace = data.get("traceback")
    trace = "".join(t for t in trace if isinstance(t, str)) if isinstance(trace, list) else ""
    detail = f"{node}: {_text(data.get('exception_type'))}: {message}\n{trace}"[:8000]
    lower = message.lower()
    if "out of memory" in lower or "outofmemory" in _text(data.get("exception_type")).lower():
        text = "The graphics card has too little free memory for this model."
    elif node.startswith("CLIPTextEncode") and "clip" in lower and (
            "none" in lower or "invalid" in lower):
        text = "This model has no text encoder of its own, so this printer can't use it."
    elif node.startswith("VAEDecode") and ("none" in lower or "invalid" in lower):
        text = "This model has no picture decoder of its own, so this printer can't use it."
    elif node.startswith("CheckpointLoader"):
        text = "ComfyUI can't load this model."
    else:
        text = f"ComfyUI couldn't make this picture: {message[:160] or 'no reason given'}"
    return ComfyError(text, detail)


def _refusal(graph, answer, status, data):
    """Why the server didn't take a workflow."""
    detail = f"error {status}: {_printable(data, 8000)}"
    answer = answer if isinstance(answer, dict) else {}
    reasons = []
    nodes = answer.get("node_errors")
    for name, problem in nodes.items() if isinstance(nodes, dict) else ():
        errors = problem.get("errors") if isinstance(problem, dict) else None
        for error in errors if isinstance(errors, list) else ():
            if not isinstance(error, dict):
                continue
            extra = error.get("extra_info")
            extra = extra if isinstance(extra, dict) else {}
            if error.get("type") == "value_not_in_list" and extra.get("received_value"):
                reasons.append(f"it doesn't have {str(extra['received_value'])[:120]}")
            else:
                kind = graph.get(name, {}).get("class_type", "a node")
                said = _text(error.get("message"), 100) + " " + _text(error.get("details"), 100)
                reasons.append(f"{kind}: {said.strip()}")
    error = answer.get("error")
    if not reasons:
        reasons.append(_text(error.get("message") if isinstance(error, dict) else error, 160)
                       or f"error {status}")
    return ComfyError("ComfyUI didn't accept this: " + "; ".join(dict.fromkeys(reasons[:3])), detail)
