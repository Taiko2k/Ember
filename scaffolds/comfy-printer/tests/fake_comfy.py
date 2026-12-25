"""A stand-in for a ComfyUI server, for the tests. It makes no pictures: it keeps
a queue, reports progress and hands out a tiny PNG with the workflow in it.

Written from ComfyUI's documentation of its routes and messages. As a program,
it stands for main.py of a fake installation.
"""

import base64
import hashlib
import json
import struct
import sys
import threading
import time
import urllib.parse
import uuid
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SEED = {"min": 0, "max": 2**64 - 1}


def png(texts, kind=b"tEXt"):
    def chunk(name, data):
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))
    out = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 0, 0, 0, 0))
    for key, text in texts.items():
        key = key.encode() + b"\0"
        if kind == b"zTXt":
            out += chunk(kind, key + b"\0" + zlib.compress(text.encode("latin-1")))
        elif kind == b"iTXt":
            out += chunk(kind, key + b"\0\0\0\0" + text.encode())
        else:
            out += chunk(kind, key + text.encode("latin-1"))
    return out + chunk(b"IDAT", zlib.compress(b"\0\0")) + chunk(b"IEND", b"")


class FakeComfy:
    def __init__(self, port=0, step=0.01, steps=None):
        self.checkpoints = ["sd_xl_base_1.0.safetensors", "v1-5-pruned-emaonly.safetensors"]
        self.unets, self.clips, self.vaes = [], [], []
        self.metadata = {}
        self.types = {}              # further node types
        self.lacks = set()
        self.argv = []
        self.step, self.steps = step, steps
        self.previews, self.asked_for = False, {}
        self.ws_works = True
        self.own_ids = False         # like servers that choose the prompt id
        self.old_combo = True
        self.break_with = None       # an execution error
        self.view_data = None
        self.pending, self.running = [], None
        self.history, self.files, self.graphs = {}, {}, {}
        self.order, self.interrupts, self.deleted = [], [], []
        self.stop_now = False
        self.sizes, self.freed = {}, []
        self.sockets = {}
        self.lock = threading.Condition()
        self.closed = False
        fake = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                fake.get(self)

            def do_POST(self):
                fake.post(self)

        class Web(ThreadingHTTPServer):
            daemon_threads = True

            def handle_error(self, *_):
                pass

        self.http = Web(("127.0.0.1", port), Handler)
        self.port = self.http.server_address[1]
        self.address = f"http://127.0.0.1:{self.port}"
        threading.Thread(target=self.http.serve_forever, args=(0.02,), daemon=True).start()
        threading.Thread(target=self.work, daemon=True).start()

    def close(self):
        with self.lock:
            self.closed = True
            self.lock.notify_all()
            sockets, self.sockets = list(self.sockets.values()), {}
        self.http.shutdown()
        self.http.server_close()
        for sock in sockets:
            try:
                sock.shutdown(2)
            except OSError:
                pass

    # Node types

    def node(self, name):
        def files(names):
            return [names] if self.old_combo else ["COMBO", {"options": names}]
        known = {
            "CheckpointLoaderSimple": {"ckpt_name": files(self.checkpoints)},
            "UNETLoader": {"unet_name": files(self.unets), "weight_dtype": files(["default"])},
            "CLIPLoader": {"clip_name": files(self.clips)},
            "DualCLIPLoader": {"clip_name1": files(self.clips), "clip_name2": files(self.clips)},
            "VAELoader": {"vae_name": files(self.vaes)},
            "LoraLoader": {"lora_name": files(["film.safetensors"])},
            "KSampler": {"seed": ["INT", SEED]}, "KSamplerAdvanced": {"noise_seed": ["INT", SEED]},
        }
        for plain in ("CLIPTextEncode", "EmptyLatentImage", "EmptySD3LatentImage", "VAEDecode",
                      "SaveImage", "FluxGuidance", "ConditioningZeroOut", "ModelSamplingAuraFlow",
                      "ConditioningCombine", "PrimitiveInt", "SaveCheckpoint"):
            known[plain] = {}
        if name in self.lacks:
            return None
        if name in self.types:
            return self.types[name]
        if name in known:
            return {"input": {"required": known[name]}, "python_module": "nodes"}
        return None

    # HTTP

    def reply(self, request, data, status=200):
        if not isinstance(data, bytes):
            data = json.dumps(data).encode()
        request.send_response(status)
        request.send_header("Content-Length", str(len(data)))
        request.end_headers()
        request.wfile.write(data)

    def get(self, request):
        url = urllib.parse.urlsplit(request.path)
        query = dict(urllib.parse.parse_qsl(url.query))
        parts = [urllib.parse.unquote(p) for p in url.path.split("/")[1:]]
        if parts[0] == "ws":
            self.socket(request, query["clientId"])
        elif parts[0] == "system_stats":
            self.reply(request, {"system": {"os": "posix", "argv": self.argv}, "devices": []})
        elif parts[0] == "object_info":
            found = self.node(parts[1])
            self.reply(request, {parts[1]: found} if found else {})
        elif parts[0] == "experiment" and self.sizes:
            self.reply(request, [{"name": n, "size": s} for n, s in self.sizes.get(parts[2], {}).items()])
        elif parts[0] == "view_metadata":
            found = self.metadata.get(query["filename"])
            self.reply(request, found or b"", 200 if found else 404)
        elif parts[0] == "queue":
            with self.lock:
                self.reply(request, {"queue_running": [self.running] if self.running else [],
                                     # not in order, as in a heap
                                     "queue_pending": self.pending[:1] + self.pending[:0:-1]})
        elif parts[0] == "history":
            found = self.history.get(parts[1])
            self.reply(request, {parts[1]: found} if found else {})
        elif parts[0] == "view":
            found = self.files.get((query["filename"], query["subfolder"], query["type"]))
            self.reply(request, self.view_data or found or b"", 200 if found else 404)
        else:
            self.reply(request, b"", 404)

    def post(self, request):
        body = json.loads(request.rfile.read(int(request.headers.get("Content-Length", 0))) or b"{}")
        path = request.path
        if path == "/prompt":
            errors = self.validate(body["prompt"])
            if errors:
                self.reply(request, {"error": {"type": "prompt_outputs_failed_validation",
                                               "message": "Prompt outputs failed validation"},
                                     "node_errors": errors}, 400)
                return
            self.asked_for = body.get("extra_data", {})
            given = str(uuid.uuid4()) if self.own_ids else body.get("prompt_id") or str(uuid.uuid4())
            self.reply(request, {"prompt_id": given, "number": self.add(
                body["prompt"], body.get("client_id"), given), "node_errors": {}})
        elif path == "/queue":
            with self.lock:
                for prompt_id in body.get("delete", []):
                    self.deleted.append(prompt_id)
                    self.pending = [p for p in self.pending if p[1] != prompt_id]
            self.reply(request, b"")
        elif path == "/free":
            self.freed.append(body)
            self.reply(request, b"")
        elif path == "/interrupt":
            with self.lock:
                self.interrupts.append(body.get("prompt_id"))
                if self.running and body.get("prompt_id") in (None, self.running[1]):
                    self.stop_now = True
            self.reply(request, b"")
        else:
            self.reply(request, b"", 404)

    def validate(self, graph):
        errors = {}
        for name, node in graph.items():
            for field, spec in (self.node(node["class_type"]) or {"input": {"required": {}}})[
                    "input"]["required"].items():
                options = spec[0] if isinstance(spec[0], list) else (
                    spec[1].get("options") if spec[0] == "COMBO" else None)
                if options is not None and node["inputs"].get(field) not in options:
                    errors[name] = {"class_type": node["class_type"], "errors": [{
                        "type": "value_not_in_list", "message": "Value not in list",
                        "details": field, "extra_info": {"received_value": node["inputs"].get(field)}}]}
        return errors

    # The queue

    def add(self, graph, client=None, prompt_id=None, hold=False):
        """Also used by the tests for jobs of someone else."""
        prompt_id = prompt_id or str(uuid.uuid4())
        with self.lock:
            number = len(self.graphs)
            self.graphs[prompt_id] = graph
            self.pending.append([number, prompt_id, graph, {"client_id": client, "hold": hold}, []])
            self.lock.notify_all()
            return number

    def foreign(self):
        """A job of someone else that runs until it is let go of."""
        prompt_id = str(uuid.uuid4())
        self.add({}, None, prompt_id, hold=True)
        while not self.running or self.running[1] != prompt_id:
            time.sleep(0.005)
        return prompt_id

    def let_go(self):
        with self.lock:
            self.running[3]["hold"] = False

    def tell(self, client, kind, **data):
        sock = self.sockets.get(client)
        if sock:
            try:
                self.frame(sock, 2, b"\0\0\0\1" + b"x" * 70000)   # no preview that is known
                if kind == "progress" and self.previews:
                    self.frame(sock, 2, b"\0\0\0\1\0\0", final=False)
                    self.frame(sock, 0, b"\0\1\xff\xd8\xff" + b"y" * 70000)
                    self.frame(sock, 2, b"\0\0\0\1\0\0\0\1\xff\xd8\xff" + b"z" * 1100000)   # too large
                text = json.dumps({"type": kind, "data": data}).encode()
                self.frame(sock, 1, text[:9], final=False)
                self.frame(sock, 9, b"ping")
                self.frame(sock, 0, text[9:])
            except OSError:
                self.sockets.pop(client, None)

    @staticmethod
    def frame(sock, opcode, data, final=True):
        size = len(data)
        head = bytes([(0x80 if final else 0) | opcode])
        head += bytes([size]) if size < 126 else bytes([126]) + struct.pack(">H", size) \
            if size < 65536 else bytes([127]) + struct.pack(">Q", size)
        sock.sendall(head + data)

    def socket(self, request, client):
        if not self.ws_works:
            self.reply(request, b"", 403)
            return
        accept = base64.b64encode(hashlib.sha1(
            request.headers["Sec-WebSocket-Key"].encode()
            + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest()).decode()
        request.wfile.write(("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
                             f"Connection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").encode())
        request.close_connection = True
        self.sockets[client] = request.connection
        while request.connection.recv(4096):   # pongs
            pass

    def work(self):
        while True:
            with self.lock:
                while not self.pending and not self.closed:
                    self.lock.wait(0.5)
                if self.closed:
                    return
                self.pending.sort(key=lambda p: p[0])
                self.running = self.pending.pop(0)
                self.stop_now = False
            _, prompt_id, graph, extra, _ = self.running
            self.order.append(prompt_id)
            result = self.execute(prompt_id, graph, extra)
            with self.lock:
                if self.closed:
                    return
                self.history[prompt_id] = result
                self.running = None
            self.tell(extra["client_id"], "executing", node=None, prompt_id=prompt_id)

    def execute(self, prompt_id, graph, extra):
        client = extra["client_id"]
        self.tell(client, "execution_start", prompt_id=prompt_id)
        sampler = next((n for n in graph.values() if "steps" in n["inputs"]), {"inputs": {}})
        steps = self.steps or sampler["inputs"].get("steps", 1)
        done = 0
        while (done < steps or extra["hold"]) and not self.closed:
            if self.stop_now:
                self.tell(client, "execution_interrupted", prompt_id=prompt_id)
                return {"outputs": {}, "status": {"status_str": "error", "messages": [
                    ["execution_interrupted", {"prompt_id": prompt_id}]]}}
            time.sleep(self.step)
            done += 1
            self.tell(client, "progress", value=min(done, steps), max=steps, node="7", prompt_id=prompt_id)
        if self.break_with:
            data = {"prompt_id": prompt_id, **self.break_with}
            self.tell(client, "execution_error", **data)
            return {"outputs": {}, "status": {"status_str": "error", "messages": [["execution_error", data]]}}
        outputs = {}
        for name, node in graph.items():
            if node["class_type"] == "SaveImage":
                # The name and folder a server gives must never become a path here.
                key = (f"../../{prompt_id}_.png", "../..", "output")
                self.files[key] = png({"prompt": json.dumps(graph)})
                outputs[name] = {"images": [dict(zip(("filename", "subfolder", "type"), key))]}
        return {"outputs": outputs, "status": {"status_str": "success", "completed": True, "messages": []}}


def main():
    """Behaves as the file `behave.json` beside main.py says."""
    with open("behave.json", encoding="utf-8") as file:
        behave = json.load(file)
    with open("started", "a", encoding="utf-8") as file:
        file.write(json.dumps(sys.argv[1:]) + "\n")
    port = int(sys.argv[sys.argv.index("--port") + 1])
    for number in range(behave.get("slow", 0)):
        print(f"Loading part {number}", flush=True)
        time.sleep(0.3)
    if "fail" in behave:
        sys.exit(behave["fail"])
    fake = FakeComfy(port)
    import os
    for kind, names in (("checkpoints", fake.checkpoints), ("diffusion_models", fake.unets)):
        folder = os.path.join("models", kind)

        def look(names=names, folder=folder):
            while True:
                names[:] = sorted(n for n in os.listdir(folder) if n.endswith((".safetensors", ".ckpt")))
                time.sleep(0.05)
        threading.Thread(target=look, daemon=True).start()
    fake.clips += ["qwen_3_4b.safetensors"]
    fake.vaes += ["ae.safetensors"]
    print("To see the GUI go to: " + fake.address, flush=True)
    time.sleep(behave.get("lives", 3600))
    print("Segmentation fault", flush=True)
    os._exit(1)


if __name__ == "__main__":
    main()
