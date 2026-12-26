"""Tests the printer through its real protocol, against a stand-in for ComfyUI.

Run with: python3 -B -m unittest discover -s scaffolds/comfy-printer/tests
"""

import json
import os
import queue
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
FOLDER = os.path.dirname(HERE)
sys.path[:0] = [HERE, FOLDER]

import comfy
import install
import models
import workflow
from fake_comfy import FakeComfy, png
from origins import WEEK, Origin, Store

with open(os.path.join(FOLDER, "scaffold.toml"), "rb") as _file:
    MANIFEST = tomllib.load(_file)


def unused_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def answers(port):
    with socket.socket() as sock:
        return sock.connect_ex(("127.0.0.1", port)) == 0


def until(test, seconds=5):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if test():
            return True
        time.sleep(0.02)
    return False


class Halcyon:
    """Halcyon's side of the protocol."""

    def __init__(self, folder, port, settings=None):
        self.temp, self.data = os.path.join(folder, "temp"), os.path.join(folder, "data")
        os.makedirs(self.data, exist_ok=True)
        if settings:
            with open(os.path.join(self.data, "settings.json"), "w", encoding="utf-8") as file:
                json.dump(settings, file)
        environment = dict(os.environ, HALCYON_COMFY_PORT=str(port),
                           XDG_DATA_HOME=os.path.join(folder, "share"))
        self.process = subprocess.Popen(MANIFEST["run"], cwd=FOLDER, env=environment,
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.inbox, self.kept, self.all = queue.Queue(), [], []
        self.room = True              # None: it doesn't answer yet
        threading.Thread(target=self.read, daemon=True).start()
        self.send("start", protocol=1, temp=self.temp, data=self.data, settings={})
        self.wait("ready")

    def read(self):
        for line in self.process.stdout:
            message = json.loads(line)
            self.all.append(message)
            if message["type"] == "memory" and self.room is not None:
                self.answer_room(message)
            self.inbox.put(message)

    def send(self, kind, **fields):
        self.process.stdin.write(json.dumps({"type": kind, **fields}).encode() + b"\n")
        self.process.stdin.flush()

    def answer_room(self, message):
        ok = self.room is True
        self.send("memory", ask=message["ask"], ok=ok, text="" if ok else self.room)

    def wait(self, kind, seconds=8, when=None, **fields):
        """The first message like this that wasn't waited for yet."""
        end = time.monotonic() + seconds

        def fits(m):
            return m["type"] == kind and all(m.get(k) == v for k, v in fields.items()) \
                and (when is None or when(m))
        for message in self.kept:
            if fits(message):
                self.kept.remove(message)
                return message
        while (left := end - time.monotonic()) > 0:
            try:
                message = self.inbox.get(timeout=left)
            except queue.Empty:
                break
            if fits(message):
                return message
            self.kept.append(message)
        raise AssertionError(f"no {kind} {fields}; got {self.kept[-8:]}")

    def take(self, name="p1", **more):
        self.send("gizmo", object=name, gizmo="printer", state="taken", **more)

    def stop(self):
        if self.process.poll() is None:
            self.send("stop")
        self.process.wait(2)


class Case(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.mkdtemp(prefix="halcyon-printer-test-")
        self.addCleanup(shutil.rmtree, self.folder, True)
        self.port = unused_port()     # nothing answers here unless a test wants it

    def comfy(self, **options):
        fake = FakeComfy(**options)
        self.addCleanup(fake.close)
        return fake

    def halcyon(self, fake=None, settings=None):
        self.app = Halcyon(self.folder, fake.port if fake else self.port, settings)
        self.addCleanup(self.end, self.app)
        return self.app

    @staticmethod
    def end(app):
        if app.process.poll() is None:
            app.process.kill()
        app.process.wait()
        app.process.stdin.close()
        app.process.stdout.close()

    def file(self, name, data=b""):
        path = os.path.join(self.folder, name)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as file:
            file.write(data if isinstance(data, bytes) else data.encode())
        return path

    def inputs(self, fake, kind, index=-1):
        """The inputs of a node of a graph that the server got."""
        graph = list(fake.graphs.values())[index]
        return next(n["inputs"] for n in graph.values() if n["class_type"] == kind)

    def picture(self, name="a cat.png", seed=5, text="a cat", more=None, **changes):
        settings = models.settings("checkpoints/sd_xl_base_1.0.safetensors", "sdxl")
        graph = workflow.build(text, "checkpoints/sd_xl_base_1.0.safetensors", settings, [])
        graph["7"]["inputs"].update(seed=seed, steps=7, **changes)
        graph.update(more or {})
        return self.file(name, png({"prompt": json.dumps(graph)}))


class Memory(Case):
    def test_it_waits_for_room_and_gives_it_back(self):
        fake = self.comfy()
        fake.sizes = {"checkpoints": {"sd_xl_base_1.0.safetensors": 7 << 30}}
        app = self.halcyon(fake)
        app.room = None
        app.take()
        app.send("spoken", job="j1", object="p1", text="a fox")
        asked = app.wait("memory")
        self.assertEqual((asked["need"], asked["what"]), (9 << 30, "sd_xl_base_1.0"))
        app.wait("progress", job="j1", text="Waiting for graphics memory")
        time.sleep(0.3)
        self.assertFalse(fake.graphs)
        app.room = True
        app.answer_room(asked)
        app.wait("result", job="j1")
        self.assertEqual(app.wait("release")["ask"], asked["ask"])
        app.send("free")
        app.wait("freed")
        self.assertEqual(fake.freed, [{"unload_models": True, "free_memory": True}])

    def test_no_room_is_said_and_nothing_is_sent(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        app.room = "Insufficient VRAM: no"
        app.take()
        app.send("spoken", job="j1", object="p1", text="a fox")
        self.assertEqual(app.wait("error", job="j1")["text"], "Insufficient VRAM: no")
        self.assertFalse(fake.graphs)
        app.room = True
        app.send("run", job="j2", object="p1")
        app.wait("result", job="j2")

    def test_a_cancelled_picture_no_longer_waits(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        app.room = None
        app.take()
        app.send("spoken", job="j1", object="p1", text="a fox")
        asked = app.wait("memory")
        app.send("cancel", job="j1")
        self.assertEqual(app.wait("release")["ask"], asked["ask"])
        app.room = True
        app.send("run", job="j2", object="p1")
        app.wait("result", job="j2")
        self.assertEqual(len(fake.graphs), 1)


class Printing(Case):
    def test_spoken_prompt_becomes_a_picture(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        app.take()
        options = app.wait("options", object="p1")["options"]
        self.assertEqual([o["id"] for o in options], ["model", "shape"])
        self.assertEqual(options[0]["chosen"], "checkpoints/sd_xl_base_1.0.safetensors")
        self.assertEqual(options[0]["choices"][1]["label"], "v1-5-pruned-emaonly")
        app.send("spoken", job="j1", object="p1", text="a red fox/../in the snow")
        self.assertEqual(app.wait("set", object="p1")["text"], "a red fox/../in the snow")
        result = app.wait("result", job="j1", object="p1")
        path, = result["files"]
        self.assertEqual(path, os.path.join(app.temp, "A red fox in the snow.png"))
        self.assertEqual(result["caption"], "a red fox/../in the snow")
        self.assertEqual({m["label"] for m in app.all if m["type"] == "progress" and m["job"] == "j1"},
                         {"a red fox/../in the snow"})
        with open(path, "rb") as file:
            self.assertEqual(file.read(), next(iter(fake.files.values())))
        sampler = self.inputs(fake, "KSampler")
        self.assertEqual((sampler["steps"], sampler["cfg"]), (25, 6.0))
        fractions = [m["fraction"] for m in app.all if m["type"] == "progress" and m["fraction"]]
        self.assertGreater(len(fractions), 5)
        self.assertEqual(fractions, sorted(fractions))
        # Again: another seed and another name. Nothing else is left lying around.
        app.send("run", job="j2", object="p1")
        self.assertTrue(app.wait("result", job="j2")["files"][0].endswith("snow 2.png"))
        self.assertNotEqual(sampler["seed"], self.inputs(fake, "KSampler")["seed"])
        self.assertEqual(len(os.listdir(app.temp)), 2)
        self.assertFalse([m for m in app.all if m["type"] in ("error", "question") or m.get("input") == "environment"])
        app.stop()
        self.assertEqual(app.process.returncode, 0)

    def test_the_picture_is_seen_while_it_develops(self):
        fake = self.comfy()
        fake.previews = True
        app = self.halcyon(fake)
        app.take()
        app.wait("options", object="p1")
        app.send("spoken", job="j1", object="p1", text="a fox")
        app.wait("result", job="j1", object="p1")
        self.assertEqual(fake.asked_for["preview_method"], "latent2rgb")
        shown = [m for m in app.all if m["type"] == "progress" and "preview" in m]
        self.assertGreater(len(shown), 5)
        self.assertEqual(len({m["preview"] for m in shown}), 1)
        self.assertTrue(all(m["fraction"] and m["preview"].startswith(app.temp + os.sep) for m in shown))
        self.assertEqual(len(os.listdir(app.temp)), 1)

    def test_two_printers_and_the_order(self):
        fake = self.comfy()
        fake.old_combo = False
        app = self.halcyon(fake)
        for name, model in (("p1", "sd_xl_base_1.0"), ("p2", "v1-5-pruned-emaonly")):
            app.take(name)
            app.wait("options", object=name)
            app.send("choose", object=name, option="model", choice=f"checkpoints/{model}.safetensors")
        foreign = fake.foreign()
        app.send("spoken", job="a", object="p1", text="one")
        app.send("spoken", job="b", object="p2", text="two")
        app.send("spoken", job="c", object="p1", text="three")
        app.wait("progress", job="a", text="Next in the queue", fraction=None)
        app.wait("progress", job="c", text="3 pictures ahead in the queue", fraction=None)
        fake.let_go()
        for job, name in (("a", "p1"), ("b", "p2"), ("c", "p1")):
            app.wait("result", job=job, object=name)
        ours = [fake.graphs[i] for i in fake.order if i != foreign]
        self.assertEqual([g["4"]["inputs"]["text"] for g in ours], ["one", "two", "three"])
        self.assertEqual([g["6"]["inputs"]["width"] for g in ours], [1024, 512, 1024])

    def test_without_live_messages_and_with_own_ids(self):
        fake = self.comfy()
        fake.ws_works, fake.own_ids = False, True
        app = self.halcyon(fake)
        app.take()
        app.send("spoken", job="j", object="p1", text="x")
        app.wait("result", job="j")

    def test_cancel(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        app.take()
        foreign = fake.foreign()
        app.send("spoken", job="waiting", object="p1", text="one")
        app.wait("progress", job="waiting", text="Next in the queue")
        app.send("cancel", job="waiting")
        self.assertTrue(until(lambda: not fake.pending))
        time.sleep(0.2)
        self.assertEqual(fake.interrupts, [])       # someone else's job goes on
        self.assertEqual(fake.running[1], foreign)
        fake.let_go()
        fake.steps = 1000
        app.send("spoken", job="running", object="p1", text="two")
        app.wait("progress", job="running", when=lambda m: m["fraction"])
        mine = fake.running[1]
        app.send("cancel", job="running")
        self.assertTrue(until(lambda: fake.running is None))
        self.assertEqual(fake.interrupts, [mine])
        time.sleep(0.2)
        self.assertFalse([m for m in app.all if m["type"] in ("result", "error")])
        # Putting the printer away cancels too.
        app.send("spoken", job="gone", object="p1", text="three")
        app.wait("progress", job="gone", when=lambda m: m["fraction"])
        app.send("gizmo", object="p1", gizmo="printer", state="gone")
        self.assertTrue(until(lambda: len(fake.interrupts) == 2))

    def test_stop_takes_back_our_jobs_only(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        app.take()
        foreign = fake.foreign()
        app.send("spoken", job="j", object="p1", text="one")
        app.wait("progress", job="j", text="Next in the queue")
        app.stop()
        self.assertFalse(fake.pending)
        self.assertEqual((fake.running[1], fake.interrupts), (foreign, []))

    def test_server_lost_in_the_middle(self):
        fake = self.comfy()
        fake.steps = 10000
        app = self.halcyon(fake)
        app.take()
        app.send("spoken", job="j", object="p1", text="one")
        app.wait("progress", job="j", when=lambda m: m["fraction"])
        fake.close()
        self.assertIn("stopped answering", app.wait("error", job="j", seconds=12)["text"])
        app.send("run", job="k", object="p1")
        self.assertEqual(app.wait("error", job="k")["inputs"], ["environment"])

    def test_errors_from_comfyui(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        app.take()
        fake.break_with = {"node_type": "CLIPTextEncode", "exception_type": "RuntimeError",
                           "exception_message": "ERROR: clip input is invalid: None", "traceback": ["line"]}
        app.send("spoken", job="a", object="p1", text="one")
        error = app.wait("error", job="a")
        self.assertIn("no text encoder", error["text"])
        self.assertIn("RuntimeError", error["detail"])
        fake.break_with = None
        fake.view_data = b"<html>not a picture"
        app.send("run", job="b", object="p1")
        self.assertIn("not a picture", app.wait("error", job="b")["text"])
        self.assertEqual(os.listdir(app.temp), [])
        # A job that someone deletes from the queue.
        fake.foreign()
        app.send("run", job="c", object="p1")
        app.wait("progress", job="c", text="Next in the queue")
        fake.pending.clear()
        self.assertIn("no longer has", app.wait("error", job="c", seconds=10)["text"])


class Models(Case):
    def test_families_get_their_own_graph(self):
        fake = self.comfy()
        fake.unets += ["z_image_turbo_bf16.safetensors", "flux1-schnell.safetensors",
                       "wan2.2_t2v.safetensors", "mystery.safetensors", "qwen_image_fp8.safetensors"]
        fake.clips += ["clip_l.safetensors", "t5xxl_fp8_e4m3fn.safetensors", "qwen_3_4b.safetensors"]
        fake.vaes += ["ae.safetensors"]
        app = self.halcyon(fake)
        app.take()
        choices = app.wait("options")["options"][0]["choices"]
        cannot = [c["label"] for c in choices if c["label"].endswith("(can't print)")]
        self.assertEqual(cannot, ["wan2.2_t2v (can't print)", "mystery (can't print)"])
        app.send("input", object="p1", input="prompt", text="hello")

        def choose(model, job):
            app.send("choose", object="p1", option="model", choice="diffusion_models/" + model)
            app.send("run", job=job, object="p1")
        choose("z_image_turbo_bf16.safetensors", "z")
        app.wait("result", job="z")
        self.assertEqual(self.inputs(fake, "CLIPLoader"),
                         {"clip_name": "qwen_3_4b.safetensors", "type": "lumina2"})
        self.assertEqual(self.inputs(fake, "KSampler")["sampler_name"], "res_multistep")
        choose("flux1-schnell.safetensors", "f")
        app.wait("result", job="f")
        self.assertEqual(self.inputs(fake, "DualCLIPLoader")["clip_name1"], "clip_l.safetensors")
        self.assertEqual(self.inputs(fake, "KSampler")["steps"], 4)
        before = len(fake.graphs)
        choose("wan2.2_t2v.safetensors", "w")
        self.assertIn("makes videos", app.wait("error", job="w")["text"])
        choose("mystery.safetensors", "m")
        self.assertIn("doesn't know", app.wait("error", job="m")["text"])
        choose("qwen_image_fp8.safetensors", "q")
        self.assertIn("qwen_2.5_vl_7b", app.wait("error", job="q")["text"])
        self.assertEqual(len(fake.graphs), before)

    def test_unrecognised_checkpoint(self):
        fake = self.comfy()
        fake.checkpoints[:] = ["dreams.safetensors", "known.safetensors"]
        fake.metadata["known.safetensors"] = {"modelspec.architecture": "stable-diffusion-v1"}
        app = self.halcyon(fake)
        app.take()
        kind = app.wait("options")["options"][1]
        self.assertEqual((kind["id"], kind["chosen"]), ("kind", "sdxl"))
        app.send("choose", object="p1", option="kind", choice="sd15")
        self.assertEqual(app.wait("options")["options"][1]["chosen"], "sd15")
        app.send("spoken", job="a", object="p1", text="one")
        app.wait("result", job="a")
        self.assertEqual(self.inputs(fake, "EmptyLatentImage")["width"], 512)
        app.send("choose", object="p1", option="model", choice="checkpoints/known.safetensors")
        self.assertEqual([o["id"] for o in app.wait("options")["options"]], ["model", "shape"])

    def test_the_shape(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        app.take()
        self.assertEqual(app.wait("options")["options"][1]["chosen"], "square")
        app.send("choose", object="p1", option="shape", choice="round")
        app.send("choose", object="p1", option="shape", choice="portrait")
        app.wait("options", when=lambda m: m["options"][1]["chosen"] == "portrait")
        app.send("spoken", job="a", object="p1", text="a tower")
        app.send("choose", object="p1", option="shape", choice="landscape")   # not for the one before
        app.send("spoken", job="b", object="p1", text="a valley")
        app.wait("result", job="b")
        sizes = [(i["width"], i["height"]) for i in (self.inputs(fake, "EmptyLatentImage", n) for n in (-2, -1))]
        self.assertEqual(sizes, [(832, 1216), (1216, 832)])
        app.take("p2")
        self.assertEqual(app.wait("options", object="p2")["options"][1]["chosen"], "landscape")
        for _, settings in models.FAMILIES.values():
            for shape in ("square", "portrait", "landscape"):
                width, height = models.sides(settings.size, shape)
                self.assertFalse(width % 16 or height % 16)
                self.assertLess(abs(width * height / settings.size ** 2 - 1), 0.51)

    def test_what_is_missing(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        app.take()
        app.wait("options")
        app.send("run", job="a", object="p1")          # a prompt is not needed
        app.wait("result", job="a")
        self.assertEqual(self.inputs(fake, "CLIPTextEncode")["text"], "")
        fake.checkpoints.clear()
        app.take("p2")
        app.send("run", job="b", object="p2")
        self.assertEqual(app.wait("error", job="b")["inputs"], ["model"])
        app.send("spoken", job="c", object="p2", text="x")
        self.assertEqual(app.wait("error", job="c")["inputs"], ["model"])

    def test_names(self):
        for name, kind in (("checkpoints/juggernautXL_v9.safetensors", "sdxl"),
                           ("checkpoints/v1-5-pruned.ckpt", "sd15"),
                           ("checkpoints/sd3.5_large_fp8.safetensors", "sd3"),
                           ("checkpoints/flux1-dev-fp8.safetensors", "flux-dev"),
                           ("checkpoints/dreamshaper_8.safetensors", None),
                           ("diffusion_models/z_image_bf16.safetensors", "z-image"),
                           ("diffusion_models/something_zitV3.safetensors", "z-image-turbo"),
                           ("diffusion_models/deposit_v2.safetensors", None),
                           ("diffusion_models/SomeAnima_v1_bf16.safetensors", "anima"),
                           ("checkpoints/animagine_v4.safetensors", None)):
            self.assertEqual(models.family(name), kind, name)
        for name in ("checkpoints/sd_xl_refiner_1.0.safetensors", "checkpoints/svd_xt.safetensors",
                     "diffusion_models/flux2-dev.safetensors", "checkpoints/sd-v1-5-inpainting.ckpt",
                     "diffusion_models/qwen_image_edit_2511.safetensors"):
            with self.assertRaises(models.Unfit, msg=name):
                models.family(name)
        fast = models.settings("checkpoints/sdxl_lightning_4step.safetensors", "sdxl")
        self.assertEqual((fast.steps, fast.cfg, fast.size), (4, 1.0, 1024))
        self.assertEqual(workflow.file_stem("../..\0/:*"), "Picture")
        self.assertLessEqual(len(workflow.file_stem("雪" * 500).encode()), 180)


class Loading(Case):
    def test_how_far_it_is(self):
        said, read = [], [500]
        job = comfy.Job(lambda *step: said.append(step), None)
        job.loads, job.bytes_read = {"1": 600, "2": 400, "3": 5000}, lambda: read[0]
        server = comfy.Server("127.0.0.1:1")
        server.jobs[job.prompt_id] = job

        def hear(kind, **data):
            server._hear(json.dumps({"type": kind, "data": {"prompt_id": job.prompt_id, **data}}))
        hear("execution_start")
        self.assertEqual(said[-1], (None, "Loading the model"))
        hear("execution_cached", nodes=["3", "8"])        # that one is loaded already
        self.assertEqual(job.loading()[0], None)
        for more, fraction in ((250, 0.25), (650, 0.65), (640, 0.65), (3000, 0.99)):
            read[0] = 500 + more
            self.assertEqual(job.loading(), (fraction, "Loading the model"))
        # Nothing to load, or nobody who can tell.
        hear("execution_cached", nodes=["1", "2", "3"])
        self.assertEqual(job.to_read, 0)
        other = comfy.Job(None, None)
        other.loads = {"1": 5}
        other.load(set())
        self.assertEqual(other.loading(), (None, "Loading the model"))
        other.bytes_read = lambda: None                   # the program has ended
        other.load(set())
        self.assertEqual(other.loading(), (None, "Loading the model"))

    def test_who_is_asked(self):
        with socket.create_server(("127.0.0.1", 0)) as sock:
            self.assertEqual(list(install.listeners(sock.getsockname()[1])), [str(os.getpid())])
        self.assertGreaterEqual(install.bytes_read(os.getpid()), 0)
        self.assertIsNone(install.bytes_read("nobody"))


class Inputs(Case):
    def test_prompt_from_a_file_and_bad_files(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        app.take()
        app.wait("options")
        path = self.file("p.txt", "A blue house.\nBy the sea.")
        app.send("input", object="p1", input="prompt", files=[path])
        app.send("run", job="a", object="p1")
        self.assertTrue(app.wait("result", job="a")["files"][0].endswith("/A blue house By the sea.png"))
        self.file("p.txt", "A green house")          # read again at every run
        app.send("run", job="b", object="p1")
        app.wait("result", job="b")
        self.assertEqual(self.inputs(fake, "CLIPTextEncode")["text"], "A green house")
        # What can't be used is said, and what was there before stays.
        os.mkfifo(os.path.join(self.folder, "pipe.txt"))
        for bad, said in ((self.file("binary.txt", b"\xff\xfe\0"), "not text"),
                          (self.file("empty.txt", " \n"), "empty"),
                          (self.file("big.txt", "x" * 70000), "too big"),
                          (os.path.join(self.folder, "gone.txt"), "gone"),
                          (os.path.join(self.folder, "pipe.txt"), "text file")):
            app.send("input", object="p1", input="prompt", files=[bad])
            self.assertIn(said, app.wait("error", job=None, object="p1")["text"])
            back = app.wait("set", object="p1", input="prompt")
            self.assertEqual((back["files"], back.get("text")), ([path], None))
        app.send("run", job="c", object="p1")
        app.wait("result", job="c")
        os.unlink(path)
        app.send("run", job="d", object="p1")
        self.assertEqual(app.wait("error", job="d")["inputs"], ["prompt"])
        app.send("input", object="p1", input="prompt", text="typed")   # the last one counts
        app.send("input", object="p1", input="prompt", files=[path])
        app.wait("error", job=None)
        self.assertEqual(app.wait("set", object="p1", input="prompt")["text"], "typed")
        app.send("run", job="e", object="p1")
        app.wait("result", job="e")
        app.send("input", object="p1", input="prompt")
        app.send("run", job="f", object="p1")
        app.wait("result", job="f")
        self.assertEqual(self.inputs(fake, "CLIPTextEncode")["text"], "")

    def test_runs_keep_the_values_of_their_moment(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        app.take()
        app.wait("options")
        fake.foreign()
        app.send("input", object="p1", input="prompt", text="first")
        app.send("run", job="a", object="p1")
        app.send("input", object="p1", input="prompt", text="second")
        app.send("choose", object="p1", option="model", choice="checkpoints/v1-5-pruned-emaonly.safetensors")
        app.send("run", job="b", object="p1")
        app.wait("progress", job="b", text="2 pictures ahead in the queue")
        fake.let_go()
        self.assertIn("First", app.wait("result", job="a")["files"][0])
        self.assertIn("Second", app.wait("result", job="b")["files"][0])
        widths = [g["6"]["inputs"]["width"] for g in list(fake.graphs.values())[1:]]
        self.assertEqual(widths, [1024, 512])


def tensors(*names, **about):
    header = {n: {"dtype": "F16", "shape": [1], "data_offsets": [0, 2]} for n in names}
    if about:
        header["__metadata__"] = about
    raw = json.dumps(header).encode()
    return struct.pack("<Q", len(raw)) + raw + b"\0\0"


CHECKPOINT = tensors("model.diffusion_model.a", "first_stage_model.b", "conditioner.c")


class Installation(Case):
    def install(self, below="ComfyUI", venv=True, **behave):
        """A fake installation: the documented layout with the stand-in as main.py."""
        root = os.path.join(self.folder, "place", below)
        for name in ("nodes.py", "server.py", "execution.py", "comfy/x", "models/loras/x",
                     "models/checkpoints/sd_xl_base_1.0.safetensors",
                     "models/diffusion_models/z_image_turbo.safetensors"):
            self.file(os.path.join("place", below, name))
        shutil.copy(os.path.join(HERE, "fake_comfy.py"), os.path.join(root, "main.py"))
        self.file(os.path.join("place", below, "behave.json"), json.dumps(behave))
        if venv:
            os.makedirs(os.path.join(root, ".venv/bin"))
            os.symlink(sys.executable, os.path.join(root, ".venv/bin/python"))
        return root

    @staticmethod
    def starts(root):
        try:
            with open(os.path.join(root, "started"), encoding="utf-8") as file:
                return [json.loads(line) for line in file]
        except FileNotFoundError:
            return []

    def port_of(self, root):
        arguments = self.starts(root)[-1]
        return int(arguments[arguments.index("--port") + 1])

    def connect(self, app, path, name="p1"):
        app.send("input", object=name, input="environment", files=[path])

    def test_set_up_by_folder(self):
        root = self.install()
        app = self.halcyon()
        app.take()
        needs = app.wait("needs", object="p1")
        self.assertEqual((needs["input"], needs["actions"]),
                         ("environment", [{"id": "agent-setup", "label": "Ask the agent"}]))
        self.assertFalse([m for m in app.all if m["type"] in ("options", "question", "agent")])
        app.send("spoken", job="early", object="p1", text="x")
        self.assertEqual(app.wait("error", job="early")["inputs"], ["environment"])
        wrong = os.path.join(self.folder, "wrong")
        os.makedirs(wrong)
        self.connect(app, wrong)
        self.assertIn("not a ComfyUI folder", app.wait("error", job=None, object="p1")["text"])
        self.assertIn("main.py", app.wait("needs", input="environment")["text"])
        self.connect(app, os.path.join(root, "models"))       # near enough
        app.wait("needs", when=lambda m: "input" not in m)
        self.assertTrue(app.wait("options")["options"][0]["chosen"])
        self.assertEqual(self.starts(root), [["--listen", "127.0.0.1", "--port", str(self.port),
                                             "--disable-auto-launch"]])
        app.send("run", job="j", object="p1")
        app.wait("result", job="j", seconds=10)
        app.stop()
        self.assertTrue(until(lambda: not answers(self.port)))
        # Next time it starts by itself.
        app = self.halcyon()
        app.take()
        app.wait("options")
        self.assertEqual(len(self.starts(root)), 2)
        os.kill(app.process.pid, signal.SIGKILL)            # even then it is stopped
        self.assertTrue(until(lambda: not answers(self.port)))

    def test_parent_folder_port_taken_and_second_printer(self):
        root = self.install(slow=3)
        blocker = socket.socket()
        self.addCleanup(blocker.close)
        blocker.bind(("127.0.0.1", self.port))
        blocker.listen()
        app = self.halcyon()
        app.take("p1")
        app.wait("needs", object="p1", seconds=12)
        self.connect(app, os.path.join(self.folder, "place"))
        app.wait("progress", object="p1", job=None, text="Starting ComfyUI", fraction=None, seconds=12)
        self.assertEqual(app.wait("needs", object="p1")["actions"], [])
        app.take("p2")
        app.wait("progress", object="p2", job=None, text="Starting ComfyUI")
        app.send("spoken", job="j", object="p2", text="x")
        app.wait("progress", job="j", text="Starting ComfyUI")
        for name in ("p1", "p2"):
            app.wait("progress", object=name, job=None, text="")
            app.wait("needs", object=name, when=lambda m: "input" not in m)
            app.wait("options", object=name)
        self.assertFalse([m for m in app.all if m.get("object") == "p2" and m.get("input") == "environment"])
        app.wait("result", job="j")
        self.assertEqual(len(self.starts(root)), 1)
        self.assertNotEqual(self.port_of(root), self.port)
        app.stop()
        self.assertTrue(until(lambda: not answers(self.port_of(root))))

    def test_incomplete_and_several(self):
        root = self.install("one")
        os.unlink(os.path.join(root, "server.py"))
        app = self.halcyon()
        app.take()
        self.connect(app, root)
        self.assertIn("server.py missing", app.wait("error", job=None)["text"])
        self.file("place/one/server.py")
        self.install("two")
        self.connect(app, os.path.join(self.folder, "place"))
        self.assertIn("several", app.wait("error", job=None)["text"])
        self.assertEqual(self.starts(root), [])

    def test_fails_to_start(self):
        root = self.install(fail="No module named torch")
        app = self.halcyon()
        app.take()
        app.wait("needs")
        self.connect(app, root)
        self.assertIn("No module named torch", app.wait("error", job=None, object="p1")["text"])
        task = app.wait("agent", object="p1")["task"]
        for part in (root, "--listen 127.0.0.1", "No module named torch", "photo printer"):
            self.assertIn(part, task)
        self.assertIn("didn't start", app.wait("needs", when=lambda m: m.get("actions"))["text"])
        app.send("spoken", job="j", object="p1", text="x")    # tries again, but suggests nothing twice
        app.wait("error", job="j")
        self.assertEqual(len(self.starts(root)), 2)
        self.assertEqual(len([m for m in app.all if m["type"] == "agent"]), 1)

    def test_dies_later(self):
        root = self.install(lives=1.5)
        app = self.halcyon(settings={"path": root})
        app.take()
        app.wait("options")
        self.assertTrue(until(lambda: not answers(self.port)))
        self.file("place/ComfyUI/behave.json", "{}")
        app.send("spoken", job="j", object="p1", text="x")
        app.wait("result", job="j")
        self.assertEqual(len(self.starts(root)), 2)
        # It was ready before, so it only says that it is busy.
        busy = [m["text"] for m in app.all if m["type"] == "progress" and m["job"] is None]
        self.assertEqual(busy, ["Starting ComfyUI", ""] * 2)
        self.assertFalse([m for m in app.all if m["type"] == "needs" and "input" in m])

    def test_already_running_is_left_alone(self):
        root = self.install()
        fake = self.comfy()
        app = self.halcyon(fake, {"path": root})
        app.take()
        app.wait("options")
        app.stop()
        self.assertTrue(answers(fake.port))
        self.assertEqual(self.starts(root), [])

    def test_a_model_is_known_by_what_is_in_it(self):
        """Names often say nothing. ComfyUI's folder is known here, so the files are read."""
        def model(place, **shapes):
            header = json.dumps({n: {"dtype": "F16", "shape": s, "data_offsets": [0, 0]}
                                 for n, s in shapes.items()}).encode()
            self.file(f"place/ComfyUI/models/{place}", len(header).to_bytes(8, "little") + header)
        unet, net = "model.diffusion_model.", "input_blocks.0.0.weight"
        root, fake = self.install(), self.comfy()
        old = {"cond_stage_model.transformer.x": [1]}
        model("checkpoints/dream.safetensors", **{unet + net: [320, 4, 3, 3]}, **old)
        model("checkpoints/fill.safetensors", **{unet + net: [320, 9, 3, 3]}, **old)
        model("checkpoints/large.safetensors",
              **{unet + net: [320, 4, 3, 3], "conditioner.embedders.1.x": [1]})
        model("diffusion_models/real.safetensors", **{unet + "cap_embedder.1.weight": [3840, 2560]})
        model("diffusion_models/drawn.safetensors",
              **{"net.llm_adapter.embed.weight": [1, 1], "net.blocks.0.mlp.layer1.weight": [1, 1]})
        model("diffusion_models/odd.safetensors", **{"net.other": [1]})
        fake.checkpoints = ["dream.safetensors", "large.safetensors"]
        fake.unets = ["real.safetensors", "drawn.safetensors", "odd.safetensors"]
        fake.clips = ["qwen_3_4b.safetensors", "qwen_3_06b_base.safetensors"]
        fake.vaes = ["qwen_image_vae.safetensors", "z_image_ae.safetensors"]
        app = self.halcyon(fake, {"path": root})
        app.take()
        choices = app.wait("options")["options"][0]["choices"]
        self.assertEqual([c["label"] for c in choices if "can't" in c["label"]], ["odd (can't print)"])

        def prints(name, **settings):
            app.send("choose", object="p1", option="model", choice=name)
            job = name.rsplit("/")[-1]
            app.send("run", job=job, object="p1")
            app.wait("result", job=job)
            sampler = self.inputs(fake, "KSampler")
            self.assertEqual({k: sampler[k] for k in settings}, settings, name)
        prints("checkpoints/dream.safetensors", steps=25, cfg=7.0)
        self.assertEqual(self.inputs(fake, "EmptyLatentImage")["width"], 512)
        prints("checkpoints/large.safetensors", steps=25, cfg=6.0)
        prints("diffusion_models/real.safetensors", steps=8, cfg=1.0)
        self.assertEqual(self.inputs(fake, "CLIPLoader")["clip_name"], "qwen_3_4b.safetensors")
        prints("diffusion_models/drawn.safetensors", steps=30, cfg=4.0)
        self.assertEqual(self.inputs(fake, "CLIPLoader")["clip_name"], "qwen_3_06b_base.safetensors")
        # Which Z-Image it is can't be told, so it can be set.
        app.send("choose", object="p1", option="model", choice="diffusion_models/real.safetensors")
        app.send("choose", object="p1", option="kind", choice="z-image")
        app.send("run", job="base", object="p1")
        app.wait("result", job="base")
        self.assertEqual(self.inputs(fake, "KSampler")["steps"], 25)
        app.send("choose", object="p1", option="model", choice="diffusion_models/odd.safetensors")
        app.send("run", job="odd", object="p1")
        self.assertIn("doesn't know", app.wait("error", job="odd")["text"])

    def test_it_runs_apart_from_the_vr_session(self):
        def group(pid):
            with open(f"/proc/{pid}/cgroup", encoding="ascii") as file:
                return file.read()
        if not install.apart():
            self.skipTest("no systemd for the user")
        app = self.halcyon(settings={"path": self.install()})
        app.take()
        app.wait("options")
        comfy = next(int(p) for p in os.listdir("/proc") if p.isdigit() and self.command_has(p, f"{self.port}")
                     and not self.command_has(p, "keeper.py"))
        self.assertNotEqual(group(comfy), group(app.process.pid))
        with open(f"/proc/{comfy}/oom_score_adj", encoding="ascii") as file:
            self.assertGreaterEqual(int(file.read()), 500)
        app.process.kill()                                  # it still ends with the printer
        self.assertTrue(until(lambda: not os.path.exists(f"/proc/{comfy}")))

    @staticmethod
    def command_has(pid, word):
        try:
            with open(f"/proc/{pid}/cmdline", "rb") as file:
                return any(w.endswith(word.encode()) for w in file.read().split(b"\0"))
        except OSError:
            return False

    def test_agent_setup(self):
        app = self.halcyon()
        app.take()
        app.wait("needs")
        app.send("action", object="p1", action="agent-setup")
        task = app.wait("agent", object="p1")["task"]
        place = os.path.join(self.folder, "share/halcyon/comfyui")
        note = os.path.join(app.data, "environment.json")
        for part in (place, note, "point the printer at an installation", "Wait for my answer", "licence", "yes", ".venv", "https://github.com/Comfy-Org/ComfyUI"):
            self.assertIn(part, task)
        app.wait("needs", when=lambda m: "agent is on it" in m["text"] and not m["actions"])
        app.send("action", object="p1", action="agent-setup")
        self.file("data/environment.json", json.dumps({"path": self.folder + "/nowhere"}))
        self.assertIn("can't be opened", app.wait("error", job=None)["text"])
        root = self.install()
        self.file("data/environment.json", json.dumps({"path": root}))
        app.wait("options")
        self.assertEqual(len(self.starts(root)), 1)
        self.assertEqual(len([m for m in app.all if m["type"] == "agent"]), 1)

    def open_folder(self, app, job):
        app.send("menu", job=job, item="open-folder", choice=None, object="p1")

    def test_open_folder(self):
        root = self.install()
        app = self.halcyon()
        app.take()
        app.wait("needs")
        self.open_folder(app, "none")
        self.assertIn("no ComfyUI yet", app.wait("error", job="none", object="p1")["text"])
        self.connect(app, os.path.join(root, "models/checkpoints"))
        app.wait("options")
        self.open_folder(app, "ours")
        self.assertEqual(app.wait("open", job="ours")["folder"], root)
        app.stop()
        self.assertTrue(until(lambda: not answers(self.port)))
        # One that someone else started, by a path relative to where they were.
        other = self.install("elsewhere/ComfyUI")
        running = subprocess.Popen([sys.executable, "-B", "main.py", "--port", str(self.port)], cwd=other,
                                   stdout=subprocess.DEVNULL)
        self.addCleanup(running.wait)
        self.addCleanup(running.kill)
        self.assertTrue(until(lambda: answers(self.port)))
        app = self.halcyon()          # it still knows the first folder, which is not the one in use
        app.take()
        app.wait("options")
        self.open_folder(app, "theirs")
        self.assertEqual(app.wait("open", job="theirs")["folder"], other)

    def test_open_models_and_outputs(self):
        root = self.install()
        app = self.halcyon()
        app.take()
        app.wait("needs")
        self.connect(app, root)
        app.wait("options")
        app.send("menu", job="m", item="open-models", choice=None, object="p1")
        self.assertEqual(app.wait("open", job="m")["folder"], os.path.join(root, "models"))
        app.send("menu", job="none", item="open-outputs", choice=None, object="p1")
        self.assertIn("no pictures yet", app.wait("error", job="none")["text"])
        os.makedirs(os.path.join(root, "output"))
        app.send("menu", job="o", item="open-outputs", choice=None, object="p1")
        self.assertEqual(app.wait("open", job="o")["folder"], os.path.join(root, "output"))

    def test_the_web_interface(self):
        app = self.halcyon(settings={"path": self.install()})   # not running yet
        app.take()
        app.send("menu", job="w", item="open-page", choice=None, object="p1")
        opened = app.wait("open", job="w")
        self.assertEqual(opened["url"], f"http://127.0.0.1:{self.port}")
        self.assertNotIn("folder", opened)
        self.assertTrue(answers(self.port))

    def test_folders_that_were_moved(self):
        for words, models_, outputs in (
            ([], "/c/models", "/c/output"),
            (["main.py", "--output-directory", "/pics"], "/c/models", "/pics"),
            (["--output-directory=../pics"], "/c/models", "/pics"),
            (["--base-directory", "/b"], "/b/models", "/b/output"),
            (["--base-directory", "/b", "--output-directory", "/p"], "/b/models", "/p"),
            (["--output-directory"], "/c/models", "/c/output"),
        ):
            self.assertEqual((install.part("/c", "models", words), install.part("/c", "outputs", words)),
                             (models_, outputs), words)

    def test_open_folder_that_is_not_known(self):
        fake = self.comfy()         # runs inside the test, so not from a ComfyUI folder
        app = self.halcyon(fake, {"path": self.install()})
        app.take()
        app.wait("options")
        self.open_folder(app, "a")
        self.assertIn("isn't certain", app.wait("error", job="a")["text"])
        self.end(app)
        # Any name that isn't plainly this machine counts as another one.
        app = self.halcyon(settings={"address": f"http://localhost.:{fake.port}"})
        app.take()
        app.wait("options")
        self.open_folder(app, "b")
        self.assertIn("another computer", app.wait("error", job="b")["text"])

    def test_agent_setup_declined_failed_and_done(self):
        app = self.halcyon()
        app.take()
        app.wait("needs")

        def button():
            return app.wait("needs", when=lambda m: m.get("actions"))["text"]
        for state, said in (("declined", ""), ("failed", "couldn't"), ("done", "waiting for your answer")):
            app.send("action", object="p1", action="agent-setup")
            app.wait("agent")
            app.wait("needs", when=lambda m: "agent is on it" in m["text"])
            app.send("agent", object="p1", state="started" if state != "declined" else state)
            app.send("agent", object="p1", state=state)
            self.assertIn(said, button())
        self.assertEqual(len([m for m in app.all if m["type"] == "agent"]), 3)
        app.send("action", object="p1", action="agent-setup")
        root = self.install()
        self.file("data/environment.json", json.dumps({"path": root}))
        app.send("agent", object="p1", state="done")
        app.wait("options")

    def test_agent_declined_after_a_failed_start(self):
        root = self.install(fail="Broken")
        app = self.halcyon(settings={"path": root})
        app.take()
        app.wait("agent", object="p1")
        app.send("agent", object="p1", state="declined")

        def again(job):
            app.send("spoken", job=job, object="p1", text=job)
            return app.wait("error", job=job)
        again("a")
        self.file("place/ComfyUI/behave.json", json.dumps({"fail": "Broken in another way"}))
        self.assertIn("another way", again("b")["text"])
        self.assertEqual(len([m for m in app.all if m["type"] == "agent"]), 1)
        # Once it has worked, a new problem is a new one.
        self.file("place/ComfyUI/behave.json", json.dumps({"lives": 0.8}))
        app.send("spoken", job="c", object="p1", text="c")
        app.wait("result", job="c")
        self.assertTrue(until(lambda: not answers(self.port)))
        self.file("place/ComfyUI/behave.json", json.dumps({"fail": "Something new"}))
        again("d")
        self.assertIn("Something new", app.wait("agent")["task"])

    def test_withdraw_question_about_a_model_file(self):
        root = self.install()
        new = self.file("own/myXL.safetensors", CHECKPOINT)
        app = self.halcyon(settings={"path": root})
        app.take()
        app.send("input", object="p1", input="model", files=[new])   # while it still starts
        first = app.wait("question")["ask"]
        app.send("choose", object="p1", option="model", choice="checkpoints/sd_xl_base_1.0.safetensors")
        app.wait("withdraw", ask=first)
        app.send("input", object="p1", input="model", files=[new])
        second = app.wait("question")["ask"]
        app.send("gizmo", object="p1", gizmo="printer", state="gone")
        app.wait("withdraw", ask=second)
        app.send("answer", ask=second, values={"action": "link"})    # crossed on the way
        time.sleep(0.2)
        self.assertFalse(os.path.lexists(os.path.join(root, "models/checkpoints/myXL.safetensors")))
        self.assertFalse([m for m in app.all if m["type"] == "error"])

    def test_model_files(self):
        root = self.install()
        self.file("place/ComfyUI/models/checkpoints/a/same.safetensors")
        app = self.halcyon(settings={"path": root})
        app.take()
        first = app.wait("options")["options"][0]["chosen"]

        def connect(path):
            app.send("input", object="p1", input="model", files=[path])

        def refused(path, said):
            connect(path)
            self.assertIn(said, app.wait("error", job=None, object="p1")["text"])
            self.assertEqual(app.wait("options")["options"][0]["chosen"], first)
        # By its place in the installation.
        connect(os.path.join(root, "models/diffusion_models/z_image_turbo.safetensors"))
        found = app.wait("options")["options"][0]["chosen"]
        self.assertEqual(found, "diffusion_models/z_image_turbo.safetensors")
        first = found
        # Not there yet: linked after a yes.
        new = self.file("own/myXL.safetensors", CHECKPOINT)
        link = os.path.join(root, "models/checkpoints/myXL.safetensors")
        connect(new)
        question = app.wait("question", object="p1")
        self.assertIn("checkpoints", question["title"])
        self.assertFalse(os.path.lexists(link))
        app.send("answer", ask=question["ask"], values={"action": "no"})
        app.wait("error", job=None)
        self.assertEqual(app.wait("options")["options"][0]["chosen"], first)
        self.assertFalse(os.path.lexists(link))
        connect(new)
        app.send("answer", ask=app.wait("question")["ask"], values={"action": "link"})
        self.assertEqual(app.wait("options")["options"][0]["chosen"], "checkpoints/myXL.safetensors")
        self.assertEqual(os.readlink(link), new)
        first = "checkpoints/myXL.safetensors"
        refused(self.file("own/evil.ckpt", b"x"), "program code")
        refused(self.file("own/film.safetensors", tensors("lora_unet_a")), "LoRA")
        refused(self.file("own/odd.safetensors", tensors("something")), "isn't clear")
        refused(self.file("own/huge.safetensors", struct.pack("<Q", 2**62)), "isn't clear")
        refused(self.file("own/strange.safetensors", tensors("double_blocks.0")), "doesn't know")
        refused(self.file("other/sd_xl_base_1.0.safetensors", CHECKPOINT), "different model")
        refused(os.path.join(self.folder, "own"), "not a model file")
        app.send("spoken", job="j", object="p1", text="x")
        app.wait("result", job="j")


class ModelFilesWithoutInstallation(Case):
    def test_by_name(self):
        fake = self.comfy()
        fake.checkpoints += ["a/twin.safetensors", "b/twin.safetensors", "sub/lone-xl.ckpt"]
        app = self.halcyon(fake)
        app.take()
        app.wait("options")
        for name, said in (("twin.safetensors", "several"), ("newXL.safetensors", "doesn't know where")):
            app.send("input", object="p1", input="model", files=[self.file(name, CHECKPOINT)])
            self.assertIn(said, app.wait("error", job=None)["text"])
            app.wait("options")
        app.send("input", object="p1", input="model", files=[self.file("lone-xl.ckpt")])
        self.assertEqual(app.wait("options")["options"][0]["chosen"], "checkpoints/sub/lone-xl.ckpt")


class Pictures(Case):
    def applies(self, app, path, item="regenerate"):
        app.send("applies", ask=path, item=item, files=[path])
        started = time.monotonic()
        answer = app.wait("applies", ask=path)["yes"]
        self.assertLess(time.monotonic() - started, 0.5)
        return answer

    def test_which_pictures_it_applies_to(self):
        app = self.halcyon()
        graph = json.dumps({"1": {"class_type": "KSampler", "inputs": {"seed": 1}}})
        good = png({"prompt": graph})
        self.assertTrue(self.applies(app, self.file("good.png", good)))
        self.assertTrue(self.applies(app, self.file("made.png", good), "create-printer"))
        self.assertTrue(self.applies(app, self.file("z.png", png({"prompt": graph}, b"zTXt"))))
        self.assertTrue(self.applies(app, self.file("i.png", png({"prompt": graph}, b"iTXt"))))
        damaged = good.replace(b'"seed": 1', b'"seed": 2')
        os.mkfifo(os.path.join(self.folder, "pipe.png"))
        for name, data in (
            ("plain.png", png({})), ("text.png", b"hello"), ("empty.png", b""), ("cut.png", good[:60]),
            ("damaged.png", damaged), ("json.png", png({"prompt": "{nonsense"})),
            ("shape.png", png({"prompt": "[1, 2]"})), ("deep.png", png({"prompt": "[" * 200000})),
            ("link.png", png({"prompt": '{"1":{"class_type":"A","inputs":{"x":["9",0]}}}'})),
            ("bomb.png", png({"prompt": " " * 50_000_000}, b"zTXt")),
            ("length.png", good[:33] + b"\xff\xff\xff\xfftEXtprompt\0"),
        ):
            self.assertFalse(self.applies(app, self.file(name, data)), name)
        self.assertFalse(self.applies(app, os.path.join(self.folder, "pipe.png")))
        self.assertFalse(self.applies(app, os.path.join(self.folder, "none.png")))

    def test_regenerate(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        app.take("p1")
        app.send("spoken", job="a", object="p1", text="a cat")
        made = app.wait("result", job="a")["files"][0]
        app.take("p2")
        app.send("menu", job="b", item="regenerate", choice=None, files=[made])
        result = app.wait("result", job="b", object="p1")      # the one that made it
        self.assertTrue(result["files"][0].endswith("/A cat 2.png"))
        first, second = fake.graphs.values()
        self.assertNotEqual(first["7"]["inputs"].pop("seed"), second["7"]["inputs"].pop("seed"))
        self.assertEqual({k: v["inputs"] for k, v in first.items()},
                         {k: v["inputs"] for k, v in second.items()})
        app.send("spoken", job="c", object="p2", text="x")
        app.wait("result", job="c")
        other = self.picture("other.png", filename_prefix="../../evil", more={
            "20": {"class_type": "KSamplerAdvanced", "inputs": {"noise_seed": 3, "steps": 2}},
            "21": {"class_type": "SaveCheckpoint", "inputs": {"x": ["20", 0]}}})
        app.send("menu", job="d", item="regenerate", choice=None, files=[other])
        app.wait("result", job="d", object="p2")               # the one used last
        self.assertNotIn("evil", json.dumps(list(fake.graphs.values())[-1]))
        self.assertNotIn("21", list(fake.graphs.values())[-1])   # only what makes the picture
        for name in ("p1", "p2"):
            app.send("gizmo", object=name, gizmo="printer", state="gone")
        app.send("menu", job="e", item="regenerate", choice=None, files=[other])
        self.assertNotIn("object", app.wait("result", job="e"))

    def test_regenerate_that_cannot_be(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        cases = (
            (self.picture("types.png", latent_image=["31", 0], more={
                "31": {"class_type": "FancyLatent", "inputs": {}}}), "FancyLatent"),
            (self.picture("seed.png", seed=["30", 0], more={
                "30": {"class_type": "PrimitiveInt", "inputs": {"value": 3}}}), "no seed"),
            (self.picture("lora.png", model=["32", 0], more={
                "32": {"class_type": "LoraLoader", "inputs": {
                    "model": ["1", 0], "lora_name": "gone.safetensors"}}}), "gone.safetensors"),
            (self.file("broken.png", b"hello"), "not a PNG"),
        )
        for number, (path, said) in enumerate(cases):
            app.send("menu", job=str(number), item="regenerate", choice=None, files=[path])
            self.assertIn(said, app.wait("error", job=str(number))["text"])
        self.assertFalse(fake.graphs)

    def test_add_ons_need_a_yes(self):
        fake = self.comfy()
        fake.types["RunAnything"] = {"input": {"required": {}}, "python_module": "custom_nodes.any"}
        app = self.halcyon(fake)
        path = self.picture(latent_image=["31", 0], more={"31": {"class_type": "RunAnything", "inputs": {}}})
        app.send("menu", job="a", item="regenerate", choice=None, files=[path])
        question = app.wait("question")
        self.assertIn("RunAnything", question["title"])
        app.send("answer", ask=question["ask"], values=None)
        app.wait("error", job="a")
        self.assertFalse(fake.graphs)
        app.send("menu", job="b", item="regenerate", choice=None, files=[path])
        ask = app.wait("question")["ask"]
        app.send("cancel", job="b")
        app.wait("withdraw", ask=ask)
        app.send("menu", job="c", item="regenerate", choice=None, files=[path])
        app.send("answer", ask=app.wait("question")["ask"], values={"action": "run"})
        app.wait("result", job="c")
        self.assertEqual(len([m for m in app.all if m["type"] == "withdraw"]), 1)

    def make(self, app, path, name):
        app.send("menu", job=name, item="create-printer", choice=None, files=[path])
        made = app.wait("make", job=name, gizmo="printer")
        app.take(name, tag=made["tag"])
        return made["tag"]

    def test_made_printer_survives_a_crash(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        tag = self.make(app, self.picture(), "n")
        app.wait("options", object="n")
        kept = os.path.join(app.data, "printers", tag + ".json")
        self.assertEqual(os.stat(kept).st_mode & 0o777, 0o600)
        self.assertEqual(os.stat(os.path.dirname(kept)).st_mode & 0o777, 0o700)
        app.process.kill()
        app.process.wait()
        self.assertTrue(os.path.exists(kept))
        app = self.halcyon(fake)
        app.take("n", tag=tag)
        app.send("input", object="n", input="prompt", text="a dog")
        app.send("run", job="a", object="n")
        app.wait("result", job="a")
        self.assertEqual(self.inputs(fake, "KSampler")["steps"], 7)
        self.assertEqual(self.inputs(fake, "CLIPTextEncode")["text"], "a dog")
        self.assertFalse([m for m in app.all if m["type"] == "set"])   # Halcyon knows better
        app.send("gizmo", object="n", gizmo="printer", state="gone")
        self.assertTrue(until(lambda: not os.path.exists(kept)))
        # A tag from outside is never a path.
        self.file("data/x.json", "{}")
        app.take("m", tag="../x")
        app.wait("options", object="m")
        app.send("gizmo", object="m", gizmo="printer", state="gone")
        app.stop()
        self.assertTrue(os.path.exists(os.path.join(app.data, "x.json")))

    def test_tidying(self):
        store = Store(self.folder)
        origin = Origin.of_picture(self.picture())
        tags = [str(n) * 32 for n in range(3)]
        for tag in tags:
            store.save(tag, origin)
        for tag in tags[:2]:
            os.utime(os.path.join(store.folder, tag + ".json"), (0, time.time() - WEEK - 60))
        store.tidy([tags[0]])
        self.assertEqual([store.load(t) is not None for t in tags], [True, False, True])

    def test_create_printer(self):
        fake = self.comfy()
        fake.checkpoints += ["otherXL.safetensors"]
        app = self.halcyon(fake)
        self.make(app, self.picture(), "n")
        self.assertEqual(app.wait("set", object="n", input="prompt")["text"], "a cat")
        self.assertEqual(app.wait("options", object="n")["options"][0]["chosen"],
                         "checkpoints/sd_xl_base_1.0.safetensors")

        def run(job):
            app.send("run", job=job, object="n")
            app.wait("result", job=job)
            return self.inputs(fake, "KSampler")
        first, second = run("a"), run("b")
        self.assertEqual((first["steps"], second["steps"]), (7, 7))    # the picture's own
        self.assertEqual(len({5, first["seed"], second["seed"]}), 3)
        app.send("input", object="n", input="prompt", text="a dog")
        run("c")
        self.assertEqual(self.inputs(fake, "CLIPTextEncode")["text"], "a dog")
        app.send("choose", object="n", option="model", choice="checkpoints/otherXL.safetensors")
        self.assertEqual(run("d")["steps"], 7)
        self.assertEqual(self.inputs(fake, "CheckpointLoaderSimple")["ckpt_name"], "otherXL.safetensors")
        app.send("choose", object="n", option="model", choice="checkpoints/v1-5-pruned-emaonly.safetensors")
        self.assertEqual(run("e")["steps"], 25)                        # another kind: a default graph
        app.send("choose", object="n", option="model", choice="checkpoints/sd_xl_base_1.0.safetensors")
        self.assertEqual(run("f")["steps"], 7)

    def test_change_prompt(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        app.take()
        path = self.picture()
        app.send("applies", ask="a", item="change-prompt", files=[path])
        answer = app.wait("applies", ask="a")
        self.assertEqual((answer["yes"], answer["text"]), (True, "a cat"))
        app.send("menu", job="j", item="change-prompt", choice=" a blue cat ", files=[path])
        result = app.wait("result", job="j", object="p1")
        self.assertEqual(result["caption"], "a blue cat")
        self.assertTrue(result["files"][0].endswith("/A blue cat.png"))
        self.assertEqual(self.inputs(fake, "CLIPTextEncode")["text"], "a blue cat")
        self.assertEqual(self.inputs(fake, "KSampler")["steps"], 7)
        for job, text, said in (("k", " ", "no prompt"), ("l", "x" * 70000, "too long")):
            app.send("menu", job=job, item="change-prompt", choice=text, files=[path])
            self.assertIn(said, app.wait("error", job=job)["text"])
        unclear = self.picture("unclear.png", positive=["40", 0], more={
            "40": {"class_type": "ConditioningCombine",
                   "inputs": {"conditioning_1": ["4", 0], "conditioning_2": ["5", 0]}}})
        app.send("applies", ask="b", item="change-prompt", files=[unclear])
        self.assertFalse(app.wait("applies", ask="b")["yes"])

    def test_picture_put_into_a_printer(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        app.take()
        app.wait("options")

        def connect(*files):
            app.send("input", object="p1", input="picture", files=list(files))

        def run(job):
            app.send("run", job=job, object="p1")
            app.wait("result", job=job)
            return self.inputs(fake, "KSampler")
        connect(self.picture())
        self.assertEqual(app.wait("set", input="prompt")["text"], "a cat")
        app.wait("options")
        first, second = run("a"), run("b")
        self.assertEqual((first["steps"], second["steps"]), (7, 7))
        self.assertEqual(len({5, first["seed"], second["seed"]}), 3)
        app.send("input", object="p1", input="prompt", text="a dog")
        self.assertEqual(run("c")["steps"], 7)
        self.assertEqual(self.inputs(fake, "CLIPTextEncode")["text"], "a dog")
        connect()                                       # taken out: the printer's own settings again
        self.assertEqual(run("d")["steps"], 25)
        connect(self.file("plain.png", png({})))
        app.wait("error", job=None, object="p1")
        self.assertEqual(app.wait("set", input="picture")["files"], [])
        self.assertEqual(run("e")["steps"], 25)

    def test_picture_with_add_ons_still_asks(self):
        fake = self.comfy()
        fake.types["RunAnything"] = {"input": {"required": {}}, "python_module": "custom_nodes.any"}
        app = self.halcyon(fake)
        app.take()
        app.wait("options")
        app.send("input", object="p1", input="picture", files=[self.picture(latent_image=["31", 0], more={
            "31": {"class_type": "RunAnything", "inputs": {}}})])
        app.send("run", job="a", object="p1")
        question = app.wait("question", object="p1")
        self.assertFalse(fake.graphs)
        app.send("answer", ask=question["ask"], values={"action": "run"})
        app.wait("result", job="a")

    def test_create_printer_with_an_unclear_prompt(self):
        fake = self.comfy()
        app = self.halcyon(fake)
        self.make(app, self.picture(positive=["40", 0], more={
            "40": {"class_type": "ConditioningCombine",
                   "inputs": {"conditioning_1": ["4", 0], "conditioning_2": ["5", 0]}}}), "n")
        app.wait("options", object="n")
        self.assertFalse([m for m in app.all if m["type"] == "set"])
        app.send("run", job="a", object="n")
        app.wait("result", job="a")
        self.assertEqual(self.inputs(fake, "CLIPTextEncode")["text"], "a cat")
        app.send("spoken", job="b", object="n", text="a dog")
        self.assertIn("for certain", app.wait("error", job="b")["text"])
        self.assertEqual(len(fake.graphs), 1)

    def test_create_printer_with_things_missing(self):
        fake = self.comfy()
        fake.checkpoints[:] = ["otherXL.safetensors"]
        app = self.halcyon(fake)
        self.make(app, self.picture(), "n")
        self.assertIsNone(app.wait("options", object="n")["options"][0]["chosen"])
        self.assertIn("sd_xl_base_1.0", app.wait("error", job=None, object="n")["text"])
        app.send("run", job="a", object="n")
        app.wait("error", job="a")
        app.send("choose", object="n", option="model", choice="checkpoints/otherXL.safetensors")
        app.send("run", job="b", object="n")
        app.wait("result", job="b")
        fake.lacks.add("VAEDecode")
        self.make(app, self.picture(), "m")
        self.assertIn("VAEDecode", app.wait("error", job=None, object="m")["text"])


class Manifest(unittest.TestCase):
    def test_files_are_there(self):
        for item in MANIFEST["menu"] + MANIFEST["gizmo"] + MANIFEST["gizmo"][0]["menu"]:
            self.assertTrue(os.path.isfile(os.path.join(FOLDER, item["icon"])))
        self.assertEqual([i["id"] for i in MANIFEST["gizmo"][0]["input"]],
                         ["model", "prompt", "picture", "environment"])
        # The guide speaks of what is there, by the names that the user sees.
        gizmo = MANIFEST["gizmo"][0]
        self.assertLessEqual(len(gizmo["guide"]), 2000)
        for label in [i["label"] for i in gizmo["input"]] + [gizmo["run"]]:
            self.assertIn(label, gizmo["guide"])


if __name__ == "__main__":
    unittest.main()
