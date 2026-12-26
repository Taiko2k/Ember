"""Halcyon's Comfy printer: prompts become pictures, made by ComfyUI.

Speaks Halcyon's scaffold protocol: one JSON object per line on stdin and stdout.
README.md describes how it should behave.
"""

import sys

sys.dont_write_bytecode = True   # its folder may be read-only, or a repository

import copy
import json
import os
import queue
import re
import stat
import threading
import time
import uuid

import install
import modelfile
import models
import png
import workflow
from comfy import ComfyError, Job, is_local
from finder import Finder
from origins import Origin, Store

MAX_LINE = 1024 * 1024
MAX_JOBS = 64
MAX_PROMPT = 64 * 1024
GIB = 1 << 30
WORK = 2 * GIB        # what ComfyUI needs on the graphics card besides the largest model
UNKNOWN = 6 * GIB     # a model whose size it doesn't say


class PromptError(Exception):
    """The text is for the user."""


class AddOns(Exception):
    """The workflow of a picture needs the user's agreement first."""

    def __init__(self, names):
        super().__init__()
        self.names = names


class Printer:
    def __init__(self, object_id):
        self.id = object_id
        self.model = None        # None: the default one
        self.prompt = None       # ("text", text), ("file", path) or None
        self.origin = None       # the picture whose workflow it uses
        self.own = None          # the one it was made from, which `origin` goes back to
        self.tag = None          # with which Halcyon made it, if from a picture
        self.kinds = {}          # families the user chose, by model
        self.shape = None        # one of models.SHAPES; None: the one chosen last
        self.used = 0            # higher is more recent
        self.needs = False       # what Halcyon was told it needs; None: nothing, False: not told yet
        self.starting = False    # whether Halcyon shows that ComfyUI is starting
        self.shown = None        # the server whose models Halcyon was told
        self.connecting = 0      # counts connected model files; the last one counts
        self.busy = False        # a model file is being looked at


class Task:
    """A job of Halcyon's, from its first line to its last."""

    def __init__(self, job_id, object_id):
        self.id = job_id
        self.object = object_id
        self.over = False
        self.label = ""          # its line in the queue
        self.caption = ""        # the prompt, which stays with the picture
        self.said = None         # the last progress, so as not to repeat it
        self.server = None
        self.job = None
        self.preview = None      # the file with how the picture looks so far
        self.room = None         # what it asked Halcyon for room on the graphics card with


class App(Finder):
    def __init__(self, out):
        super().__init__()
        self.out = out
        self.out_lock = threading.Lock()
        self.lock = threading.Condition(threading.RLock())
        self.temp = self.data = None
        self.settings = {}
        self.printers = {}
        self.uses = 0
        self.tasks = {}
        self.held = {}           # what is in the files of models: see look_inside
        self.origins = None      # what is kept of the pictures that printers were made from
        self.made_by = {}        # seed -> printer, to find the one that made a picture
        self.to_submit = queue.Queue()
        self.questions = {}
        self.rooms = {}          # answers about graphics memory that are waited for
        self.allowed = set()     # add-on node types the user agreed to run
        self.stopping = False

    # Messages to Halcyon

    def send(self, kind, object_id=None, **fields):
        message = {"type": kind, **fields}
        if object_id is not None:
            message["object"] = object_id
        line = json.dumps(message, ensure_ascii=False, allow_nan=False)
        # Half a surrogate pair can't be written as UTF-8.
        data = line.encode("utf-8", "replace") + b"\n"
        with self.out_lock:
            try:
                self.out.write(data)
                self.out.flush()
            except OSError:
                pass   # Halcyon is gone; stdin will say so too

    def progress(self, task, fraction, text, picture=None):
        with self.lock:
            if task.over or task.said == (fraction, text) and picture is None:
                return
            task.said = (fraction, text)
            shown = {}
            if picture is not None:
                try:
                    shown = {"preview": self.keep_preview(task, picture)}
                except OSError:
                    pass   # it can do without
            self.send("progress", task.object, job=task.id, fraction=fraction, text=text,
                      **({"label": task.label} if task.label else {}), **shown)

    def keep_preview(self, task, picture):
        """Halcyon may be reading the last one, so that is replaced as a whole."""
        task.preview = task.preview or os.path.join(self.temp, f".{uuid.uuid4().hex}.preview")
        with open(task.preview + ".part", "wb") as file:
            file.write(picture)
        os.replace(task.preview + ".part", task.preview)
        return task.preview

    @staticmethod
    def drop_preview(task):
        if task.preview:
            try:
                os.remove(task.preview)
            except OSError:
                pass

    @staticmethod
    def describe(task, text, stem=""):
        """What the queue and the print say about a job."""
        task.caption = text or ""
        line = " ".join(task.caption.split()) or stem
        task.label = line if len(line) <= 80 else line[:79] + "…"

    def end(self, task, kind, **fields):
        """The last message of a job. Later ones are dropped."""
        with self.lock:
            if task.over:
                return False
            task.over = True
            self.tasks.pop(task.id, None)
            self.drop_preview(task)
            self.release(task)
            self.send(kind, task.object, job=task.id, **fields)
            self.lock.notify_all()
            return True

    def fail(self, task, text, detail="", inputs=()):
        """`inputs`: those that have to be set first."""
        missing = {"inputs": list(inputs)} if inputs else {}
        self.end(task, "error", text=text, detail=detail, **missing)

    def complain(self, object_id, text):
        """An error that belongs to a printer and to no job."""
        self.send("error", object_id, job=None, text=text, detail="")

    def ask_user(self, object_id, title, actions, wanted):
        """Asks and waits. The chosen action, or None. `wanted`: whether the
        answer still matters."""
        ask, answer = "q" + uuid.uuid4().hex[:12], queue.Queue()
        with self.lock:
            self.questions[ask] = answer
        self.send("question", ask=ask, object=object_id, title=title, fields=[],
                  actions=[{"id": i, "label": l} for i, l in actions])
        try:
            while not self.stopping:
                if not wanted():
                    self.send("withdraw", ask=ask)
                    break
                try:
                    values = answer.get(timeout=0.2)
                    return values.get("action") if isinstance(values, dict) else None
                except queue.Empty:
                    pass
            return None
        finally:
            with self.lock:
                self.questions.pop(ask, None)

    # Graphics memory. Halcyon shares it out, so that not all models are on the card at once.

    def make_room(self, task, server, graph):
        """Waits until Halcyon has room for the models. Not for a server on another computer."""
        if not is_local(server.host):
            return
        ask, answer = "m" + uuid.uuid4().hex[:12], queue.Queue()
        what, need = self.needed(server, graph)
        with self.lock:
            if task.over:
                return
            task.room = ask
            self.rooms[ask] = answer
            self.send("memory", ask=ask, need=need, what=what)
        self.progress(task, None, "Waiting for graphics memory")
        try:
            while not (task.over or self.stopping):
                try:
                    said = answer.get(timeout=0.2)
                except queue.Empty:
                    continue
                if said.get("ok") is not True:
                    task.room = None   # there is none to give back
                    raise ComfyError(str(said.get("text") or "There is no room on the graphics card."))
                return
        finally:
            with self.lock:
                self.rooms.pop(ask, None)

    @staticmethod
    def needed(server, graph):
        """The largest model of a workflow and the bytes it takes. ComfyUI loads one after the other."""
        most, loaders = ("The picture model", 0), workflow.loaders(graph)
        for node, size in App.loads(server, graph).items():
            if size > most[1]:
                most = (models.label(loaders[node][1][-1]), size)
        return most[0], int(most[1] or UNKNOWN) + WORK

    @staticmethod
    def loads(server, graph):
        """The bytes of the model files that each node loads."""
        loaders = workflow.loaders(graph)
        sizes = {folder: server.sizes(folder) for folder in {folder for folder, _ in loaders.values()}}
        return {node: sum(sizes[folder].get(n, 0) for n in names) for node, (folder, names) in loaders.items()}

    def release(self, task):
        """Its models may leave the card from now on."""
        with self.lock:
            if task.room:
                self.send("release", ask=task.room)
                task.room = None

    def free(self):
        server = self.server
        try:
            if server and is_local(server.host):
                server.free()
        except ComfyError as error:
            print(f"models not unloaded: {error.text} {error.detail}", file=sys.stderr)
        self.send("freed")

    # Messages from Halcyon

    def handle(self, message):
        kind = message.get("type")
        if kind == "start":
            self.start(message)
        elif self.temp is None:
            return
        elif kind == "applies":
            self.spawn(self.applies, message)
        elif kind == "gizmo":
            self.gizmo(message)
        elif kind == "input":
            self.input(message)
        elif kind == "run":
            self.run(message)
        elif kind == "spoken":
            self.spoken(message)
        elif kind == "menu":
            self.menu(message)
        elif kind == "choose":
            self.choose(message)
        elif kind == "action":
            if message.get("action") == "agent-setup":
                self.agent_setup(message.get("object"))
        elif kind == "agent":
            self.agent_state(message.get("object"), message.get("state"))
        elif kind == "answer":
            with self.lock:
                answer = self.questions.get(message.get("ask"))
            if answer:
                answer.put(message.get("values"))
        elif kind == "memory":
            with self.lock:
                answer = self.rooms.get(message.get("ask"))
            if answer:
                answer.put(message)
        elif kind == "free":
            self.spawn(self.free)
        elif kind == "cancel":
            with self.lock:
                task = self.tasks.get(message.get("job"))
            if task:
                self.cancel(task)

    @staticmethod
    def spawn(function, *arguments):
        threading.Thread(target=function, args=arguments, daemon=True).start()

    def start(self, message):
        self.temp, self.data = message["temp"], message["data"]
        for folder in (self.temp, self.data):
            os.makedirs(folder, exist_ok=True)
        try:
            with open(os.path.join(self.data, "settings.json"), encoding="utf-8") as file:
                found = json.load(file)
            if isinstance(found, dict):
                self.settings = {k: v for k, v in found.items() if isinstance(v, str)}
        except (OSError, ValueError):
            pass
        self.origins = Store(self.data)
        self.spawn(self.submit_all)
        self.spawn(self.watch_for_setup)
        self.send("ready")

    def save(self, **changes):
        with self.lock:
            if all(self.settings.get(k) == v for k, v in changes.items()):
                return
            self.settings.update(changes)
            path = os.path.join(self.data, "settings.json")
            try:
                with open(path + ".new", "w", encoding="utf-8") as file:
                    json.dump(self.settings, file, indent=1)
                os.replace(path + ".new", path)
            except OSError as error:
                print(f"settings not saved: {error}", file=sys.stderr)

    def applies(self, message):
        files = message.get("files")
        yes, more = False, {}
        if message.get("item") in ("regenerate", "change-prompt", "create-printer") \
                and isinstance(files, list) and len(files) == 1:
            try:
                graph = workflow.check(png.read_workflow(files[0]))
                yes = True
                if message["item"] == "change-prompt":
                    # Only if it is certain where the prompt is. The text box starts with it.
                    places = workflow.prompt_places(workflow.only_pictures(graph))
                    yes = bool(places)
                    more = {"text": places[0][0][places[0][1]][:MAX_PROMPT]} if places else {}
            except (png.PngError, workflow.WorkflowError):
                pass
        self.send("applies", ask=message.get("ask"), yes=yes, **more)

    def printer(self, object_id):
        """The printer with this id, which is now the one last used."""
        with self.lock:
            # One that is not known yet: this program was started again after a crash.
            printer = self.printers.setdefault(object_id, Printer(object_id))
            self.uses += 1
            printer.used = self.uses
            return printer

    def gizmo(self, message):
        object_id = message.get("object")
        if message.get("state") == "gone":
            with self.lock:
                printer = self.printers.pop(object_id, None)
                tasks = [t for t in self.tasks.values() if t.object == object_id]
            for task in tasks:
                self.cancel(task)
            if printer and printer.tag:
                self.origins.remove(printer.tag)
        elif message.get("gizmo") == "printer":
            printer = self.printer(object_id)
            origin = self.origins.load(message.get("tag"))
            if origin:
                printer.origin = printer.own = origin
                printer.model, printer.tag = origin.model, message["tag"]
                if origin.text:
                    printer.prompt = ("text", origin.text)
                if not origin.told:
                    # Only the first time. After a restart Halcyon knows better what
                    # was set, and says so next.
                    if origin.text:
                        self.send("set", object_id, input="prompt", text=origin.text)
                    origin.told = True
                    self.keep(printer.tag, origin)
            self.search()
            self.show_needs()   # at once, if a start is already going on

    def keep(self, tag, origin):
        try:
            self.origins.save(tag, origin)
            return True
        except OSError as error:
            print(f"a printer's settings were not saved: {error.strerror}", file=sys.stderr)
            return False

    def tidy(self):
        with self.lock:
            live = [p.tag for p in self.printers.values() if p.tag]
        self.origins.tidy(live)

    def input(self, message):
        printer = self.printer(message.get("object"))
        name, text, files = message.get("input"), message.get("text"), message.get("files")
        path = files[0] if isinstance(files, list) and len(files) == 1 \
            and isinstance(files[0], str) else None
        if files and path is None:
            self.complain(printer.id, "Only one thing can be connected here.")
            self.show_input(printer, name)
        elif name == "prompt":
            new = ("file", path) if path else ("text", text) if text else None
            try:
                self.read_prompt(new)
                printer.prompt = new
            except PromptError as error:
                self.complain(printer.id, str(error))
                self.show_input(printer, name)
        elif name == "model":
            with self.lock:
                printer.connecting += 1
                printer.busy = bool(path)
            if path:
                self.spawn(self.connect_model, printer, path, printer.connecting)
            else:
                printer.model = None
                self.spawn(self.show_options, printer.id)
        elif name == "picture":
            self.use_picture(printer, path)
        elif name == "environment" and path:
            self.search(path)

    def use_picture(self, printer, path):
        """Prints like this picture from now on, or as before if there is none."""
        try:
            origin = Origin.of_picture(path) if path else printer.own
        except (png.PngError, workflow.WorkflowError) as error:
            self.complain(printer.id, str(error))
            self.send("set", printer.id, input="picture", files=[])
            origin = printer.own
            path = None
        with self.lock:
            if origin is printer.origin:
                return
            printer.origin = origin
            printer.connecting += 1   # a model file still being looked at doesn't count any more
            printer.busy = False
            printer.model = origin.model if origin else None
            printer.shown = None
        if path and origin.text:
            printer.prompt = ("text", origin.text)
            self.send("set", printer.id, input="prompt", text=origin.text)
        self.spawn(self.show_options, printer.id)

    def show_input(self, printer, name):
        """Tells Halcyon what an input really holds, after something didn't fit."""
        if name == "model":
            self.show_options(printer.id)
        elif name == "prompt":
            kind, value = printer.prompt or ("text", "")
            self.send("set", printer.id, input="prompt",
                      **({"files": [value]} if kind == "file" else {"text": value}))

    @staticmethod
    def read_prompt(prompt):
        """The text of a prompt, None if there is none. Files are read each time."""
        if prompt is None:
            return None
        kind, value = prompt
        if kind == "text":
            text = str(value)
            if len(text.encode("utf-8", "replace")) > MAX_PROMPT:
                raise PromptError("The prompt is too long.")
            return text.strip() or None
        try:
            fd = os.open(value, os.O_RDONLY | os.O_NONBLOCK | os.O_CLOEXEC)
            with os.fdopen(fd, "rb") as file:
                if not stat.S_ISREG(os.fstat(fd).st_mode):
                    raise PromptError("The prompt has to be a text file.")
                raw = file.read(MAX_PROMPT + 1)
        except (OSError, ValueError) as error:
            raise PromptError("The prompt's file is gone or can't be read.") from error
        if len(raw) > MAX_PROMPT:
            raise PromptError("The prompt's file is too big. It can have up to 64 KB.")
        try:
            text = raw.decode("utf-8-sig").strip()
        except UnicodeDecodeError as error:
            raise PromptError("The prompt's file is not text.") from error
        if any(c < " " and c not in "\n\r\t\f" for c in text):
            raise PromptError("The prompt's file is not text.")
        if not text:
            raise PromptError("The prompt's file is empty.")
        return text

    def new_task(self, message, object_id):
        task = Task(message.get("job"), object_id)
        with self.lock:
            full = len(self.tasks) >= MAX_JOBS
            self.tasks[task.id] = task
        if full:
            self.fail(task, "There are too many pictures waiting already.")
            return None
        return task

    def run(self, message):
        """Prints with the inputs as they are now, whatever happens to them later."""
        printer = self.printer(message.get("object"))
        task = self.new_task(message, printer.id)
        if task is None:
            return
        try:
            text = self.read_prompt(printer.prompt)
        except PromptError as error:
            self.fail(task, str(error), inputs=["prompt"])
            return
        model, turn, origin = printer.model, printer.connecting, printer.origin
        shape = self.shape_of(printer)
        self.describe(task, text, origin.stem if origin else "")
        self.progress(task, None, "Sending")
        self.to_submit.put((task, lambda server: self.prepare(server, task, printer, origin, text, model, turn, shape)))

    def spoken(self, message):
        text = str(message.get("text") or "").strip()
        if text:
            printer = self.printer(message.get("object"))
            if printer.prompt != ("text", text):
                printer.prompt = ("text", text)
                self.send("set", printer.id, input="prompt", text=text)
            self.run(message)
        else:
            task = self.new_task(message, message.get("object"))
            if task:
                self.fail(task, "Nothing was heard. Hold the button and say what to print.")

    def menu(self, message):
        files = message.get("files")
        task = self.new_task(message, message.get("object"))
        if task is None:
            return
        if message.get("item") in ("open-folder", "open-models", "open-outputs"):
            self.spawn(self.open_folder, task, message["item"][5:])
            return
        if message.get("item") == "open-page":
            self.spawn(self.open_page, task)
            return
        if message.get("item") == "change-prompt" and isinstance(files, list) and len(files) == 1:
            text = str(message.get("choice") or "").strip()
            if text and len(text.encode("utf-8", "replace")) <= MAX_PROMPT:
                self.spawn(self.regenerate, task, files[0], text)
            else:
                self.fail(task, "The prompt is too long." if text else "There is no prompt.")
            return
        work = {"regenerate": self.regenerate, "create-printer": self.create_printer}.get(message.get("item"))
        if work is None or not isinstance(files, list) or len(files) != 1:
            self.fail(task, "This works on one picture at a time.")
            return
        self.spawn(work, task, files[0])

    def choose(self, message):
        printer = self.printer(message.get("object"))
        option, choice = message.get("option"), message.get("choice")
        if not isinstance(choice, str):
            return
        with self.lock:
            if option == "model":
                printer.connecting += 1   # a file still being looked at doesn't count any more
                printer.busy = False
                printer.model = choice
                self.save(model=choice)
            elif option == "kind" and choice in models.CHOICES + models.Z_IMAGES and printer.model:
                printer.kinds[printer.model] = choice
                self.save(**{"kind:" + printer.model: choice})
            elif option == "shape" and choice in dict(models.SHAPES):
                printer.shape = choice
                self.save(shape=choice)
            self.lock.notify_all()
        self.spawn(self.show_options, printer.id)

    def cancel(self, task):
        with self.lock:
            if task.over:
                return
            task.over = True
            self.tasks.pop(task.id, None)
            self.drop_preview(task)
            self.release(task)
            self.lock.notify_all()
            server, job = task.server, task.job
        if job and server.forget(job):
            self.spawn(self.cancel_on_server, server, job)

    @staticmethod
    def cancel_on_server(server, job, seconds=10):
        try:
            server.cancel(job.prompt_id, seconds)
        except ComfyError as error:
            print(f"cancelling failed: {error.text} {error.detail}", file=sys.stderr)

    # Models

    def kind_of(self, server, printer, model):
        """(family, "known", "chosen" by the user or only "assumed"). Raises Unfit
        if there is no graph."""
        found, sure = models.family(model), True
        if not found:
            held = self.look_inside(model)
            found = models.family(model, held[0] if held else server.architecture(model))
            if held and not found:
                found, sure = models.inside(held[1])
        if found and sure:
            return found, "known"
        if not found and models.split(model)[0] != models.CHECKPOINTS:
            raise models.Unfit(f"{models.label(model)} is of a kind this printer doesn't know.")
        chosen = (printer.kinds.get(model) if printer else None) or self.settings.get("kind:" + model)
        choices = models.Z_IMAGES if found else models.CHOICES
        if chosen in choices:
            return chosen, "chosen"
        return choices[0], "assumed"

    def look_inside(self, model):
        """What a model's file has in it, if it is on this computer. Kept, as it is asked often."""
        root = self.installation()
        if root and (root, model) not in self.held:
            found = modelfile.inside(root, model)
            if not found:
                return None
            self.held[root, model] = found
        return self.held.get((root, model))

    def can_print(self, server, printer, model):
        try:
            self.kind_of(server, printer, model)
            return True
        except models.Unfit:
            return False

    @staticmethod
    def parts_for(server, settings):
        """The further files a graph needs, picked from what the server has."""
        parts, lacking = [], []
        for title, field, node, pattern, what in models.PARTS[settings.graph]:
            names = server.choices(node, field)
            name = next((n for n in names if re.search(pattern, models.plain(n))), None)
            if name is None:
                lacking.append(what)
            parts.append((title, field, name))
        if lacking:
            raise ComfyError("This model also needs " + " and ".join(lacking)
                             + ", which ComfyUI doesn't have.")
        return parts

    def default_model(self, server, listed):
        """The model used last, else the first that can be printed with, or None."""
        last = self.settings.get("model")
        ready = {}   # by graph: whether its further files are there
        for model in ([last] if last in listed else []) + listed:
            try:
                wanted = models.settings(model, self.kind_of(server, None, model)[0])
            except models.Unfit:
                continue
            if wanted.graph not in ready:
                try:
                    self.parts_for(server, wanted)
                    ready[wanted.graph] = True
                except ComfyError as error:
                    if error.refused:
                        raise
                    ready[wanted.graph] = False
            if ready[wanted.graph]:
                return model
        return None

    def shape_of(self, printer):
        if printer.origin:
            return "square"
        shape = printer.shape or self.settings.get("shape")
        return shape if shape in dict(models.SHAPES) else "square"

    def show_options(self, object_id):
        """Sends the models a printer can be set to."""
        server = self.server
        with self.lock:
            printer = self.printers.get(object_id)
        if server is None or printer is None:
            return
        try:
            listed = server.models()
            if printer.model is None and not (printer.origin and printer.origin.model is None):
                printer.model = printer.origin.model if printer.origin \
                    else self.default_model(server, listed)
            model = printer.model
            labels = [models.label(m) for m in listed]
            options = [{
                "id": "model", "label": "Model",
                "choices": [{
                    "id": m,
                    "label": (l if labels.count(l) == 1 else m) + ("" if self.can_print(server, printer, m) else " (can't print)"),
                } for m, l in zip(listed, labels)],
                "chosen": model if model in listed else None,
            }]
            if model in listed:
                try:
                    kind, how = self.kind_of(server, printer, model)
                    # With the picture's own graph the type makes no difference.
                    if how != "known" and not (printer.origin and model == printer.origin.model):
                        options.append({
                            "id": "kind", "label": "Type of model (not recognised)",
                            "choices": [{"id": k, "label": models.FAMILIES[k][0]}
                                        for k in (models.Z_IMAGES if kind in models.Z_IMAGES else models.CHOICES)],
                            "chosen": kind,
                        })
                except models.Unfit:
                    pass   # said when it is asked to print
            if printer.origin is None:   # a picture's workflow has its own size
                options.append({
                    "id": "shape", "label": "Shape",
                    "choices": [{"id": i, "label": l} for i, l in models.SHAPES],
                    "chosen": self.shape_of(printer),
                })
            first = printer.shown is None and printer.origin is not None
            with self.lock:
                if object_id not in self.printers:
                    return
                printer.shown = server
                self.send("options", object_id, options=options)
            if first:
                try:
                    self.check_graph(server, printer.origin.graph)
                except ComfyError as error:
                    self.complain(object_id, error.text)
        except ComfyError as error:
            print(f"models or nodes missing: {error.text} {error.detail}", file=sys.stderr)

    def connect_model(self, printer, path, turn):
        """Finds out which model a connected file is. If it is none that can be
        used, what was set before stays."""
        def current():
            return printer.connecting == turn and self.printers.get(printer.id) is printer

        problem, found = None, None
        try:
            found = self.find_model(printer, path, current)
        except (modelfile.FileError, models.Unfit) as error:
            problem = str(error)
        except ComfyError as error:
            problem = error.text
        except OSError:
            problem = "The model file can't be read."
        with self.lock:
            if not current():
                return
            if found:
                printer.model = found
                self.save(model=found)
            printer.busy = False
            self.lock.notify_all()
            if problem:
                self.complain(printer.id, problem)
        self.show_options(printer.id)

    def find_model(self, printer, path, current):
        """The name of a file among ComfyUI's models. Links it if the user agrees."""
        modelfile.check(path)
        with self.lock:
            while self.searching and current() and not self.stopping:
                self.lock.wait(0.5)
        server = self.server
        if server is None:
            raise ComfyError("The printer has no ComfyUI yet.")
        root = self.installation()
        listed = server.models()
        found = modelfile.find(path, listed, root)
        if found:
            self.kind_of(server, printer, found)
            return found
        if path.lower().endswith(".ckpt"):
            raise modelfile.FileError(
                "ComfyUI doesn't have this model. A .ckpt file can contain program code, so the "
                "printer doesn't link it. A .safetensors file would be fine.")
        if root is None:
            raise modelfile.FileError(
                "ComfyUI doesn't have this model, and the printer doesn't know where ComfyUI's "
                "folder is. Put the file into its models folder.")
        folder, stated, shapes = modelfile.inspect(path)
        model = f"{folder}/{os.path.basename(path)}"
        kind = models.family(model, stated) or models.inside(shapes)[0]
        if kind is None and folder != models.CHECKPOINTS:
            raise models.Unfit(f"{models.label(model)} is of a kind this printer doesn't know.")
        target = modelfile.destination(path, root, folder)
        action = self.ask_user(
            printer.id,
            f"ComfyUI doesn't have {models.label(model)} yet. Link it into its {folder} folder? "
            "The file stays where it is.",
            [("link", "Link it"), ("no", "Don't")], current)
        if action != "link" or not current():
            raise modelfile.FileError("The model isn't in ComfyUI's folder, so it wasn't set.")
        modelfile.link(path, target)
        for _ in range(4):
            if model in server.models():
                return model
            time.sleep(0.5)
        modelfile.unlink(path, target)
        raise modelfile.FileError("ComfyUI doesn't find the linked model, so the link was removed.")

    # Printing

    def submit_all(self):
        """Hands jobs to ComfyUI one after the other, in the order they came."""
        while True:
            task, prepare = self.to_submit.get()
            try:
                self.submit(task, prepare)
            except AddOns as error:
                self.spawn(self.ask_add_ons, task, prepare, error.names)
            except ComfyError as error:
                self.fail(task, error.text, error.detail, error.inputs)
            except (models.Unfit, workflow.WorkflowError, PromptError) as error:
                self.fail(task, str(error))
            except Exception as error:   # one bad job must not stop the others
                self.fail(task, "The printer couldn't handle this.", repr(error))

    def submit(self, task, prepare):
        if task.over:
            return
        server = self.need_server(task)
        graph, seeds, stem, number = prepare(server)
        self.make_room(task, server, graph)
        job = Job(
            lambda *step: self.progress(task, *step),
            lambda entry, error: self.finished(task, stem, number, entry, error),
        )
        pids = list(install.listeners(server.port)) if is_local(server.host) else []
        if len(pids) == 1:
            job.loads = self.loads(server, graph)
            job.bytes_read = lambda: install.bytes_read(pids[0])
        with self.lock:
            if task.over:
                return
            task.server = server
            if task.object is not None:
                for seed in seeds:
                    self.made_by[seed] = task.object
        server.submit(job, graph)
        with self.lock:
            task.job = job
            late = task.over
        if late and server.forget(job):   # cancelled while it was being sent
            self.cancel_on_server(server, job)

    def prepare(self, server, task, printer, origin, text, model, turn, shape):
        """The graph for a print, from the inputs as they were."""
        with self.lock:
            if printer.busy and printer.connecting == turn:
                self.progress(task, None, "Waiting for the model")
                deadline = time.monotonic() + 10   # the others wait behind this one
                while printer.busy and printer.connecting == turn and not task.over:
                    if time.monotonic() > deadline:
                        raise ComfyError("Answer the question about the model file first.")
                    self.lock.wait(0.5)
                model = printer.model
        if origin:
            found = self.prepare_from_picture(server, printer, origin, text, model)
            if found:
                return found
        listed = server.models()
        model = model or self.default_model(server, listed)
        if not model:
            error = ComfyError("ComfyUI has no model this printer can use.")
            error.inputs = ["model"]
            raise error
        if model not in listed:
            raise ComfyError(f"ComfyUI doesn't have {models.label(model)}. Choose another model.")
        settings = models.settings(model, self.kind_of(server, printer, model)[0])
        graph = workflow.build(text or "", model, settings, self.parts_for(server, settings), shape)
        types = self.check_graph(server, graph)
        return graph, workflow.reseed(graph, types), workflow.file_stem(text or ""), 1

    def prepare_from_picture(self, server, printer, origin, text, model):
        """The graph of the picture the printer was made from, with what was changed
        since. None if another kind of model needs a default graph."""
        graph = copy.deepcopy(origin.graph)
        if model not in (None, origin.model):
            if origin.model is None:
                raise workflow.WorkflowError(
                    "This picture's workflow doesn't show for certain which model it uses, so it "
                    "can't be changed here. Take a new printer for another model.")
            folder, inputs, field = workflow.model_place(graph)
            new, how = self.kind_of(server, printer, model)
            try:
                old, before = self.kind_of(server, printer, origin.model)
            except models.Unfit:
                old, before = None, None
            if not ("assumed" not in (how, before) and models.split(model)[0] == folder and new == old
                    and models.settings(model, new) == models.settings(origin.model, old)):
                return None
            inputs[field] = models.split(model)[1]
        if text != origin.text:
            places = workflow.prompt_places(graph)
            if places is None and text:
                raise workflow.WorkflowError(
                    "This picture's workflow doesn't show for certain where its prompt is, so it "
                    "can't be changed. Clear the prompt to print it as it was.")
            # Without a prompt it prints without one. Where none was found, the picture's stays.
            for inputs, name in places or () if text or origin.text else ():
                inputs[name] = text or ""
        stem, number = (workflow.file_stem(text), 1) if text else (origin.stem, origin.number)
        return self.from_picture(server, graph, stem, number)

    def from_picture(self, server, graph, stem, number):
        """Makes a graph that came from a picture ready to be run."""
        types = self.check_graph(server, graph)
        names = self.add_ons(types)
        if names:
            raise AddOns(names)
        workflow.own_file_names(graph)
        return graph, workflow.reseed(graph, types), stem, number

    @staticmethod
    def check_graph(server, graph):
        """The node types of a workflow. Says which of them or their files are missing."""
        types = {k: server.node_type(k) for k in sorted({n["class_type"] for n in graph.values()})}

        def names(missing):
            shown = ", ".join(name[:80] for name in missing[:4])
            return shown + (f" and {len(missing) - 4} more" if len(missing) > 4 else "")

        missing = [name for name, found in types.items() if found is None]
        if missing:
            raise ComfyError("ComfyUI doesn't have these nodes: " + names(missing),
                             "Missing node types: " + ", ".join(missing))
        missing = workflow.missing_files(graph, types)
        if missing:
            raise ComfyError("ComfyUI doesn't have " + names(missing),
                             "Missing model files: " + ", ".join(missing))
        return types

    def add_ons(self, types):
        """Node types that are not ComfyUI's own and not agreed to yet."""
        own = ("nodes", "comfy_extras")
        return {name for name, found in types.items()
                if str(found.get("python_module") or "").split(".")[0] not in own
                and name not in self.allowed}

    def ask_add_ons(self, task, prepare, names):
        """A picture can come from anywhere, and add-on nodes can do anything
        (or cost money), so running them is the user's decision."""
        shown = ", ".join(n[:40] for n in sorted(names)[:4]) + (" and others" if len(names) > 4 else "")
        self.progress(task, None, "Waiting for your answer")
        action = self.ask_user(
            task.object,
            f"This picture's workflow uses add-ons: {shown}. Only run it if you trust the picture.",
            [("run", "Run it"), ("no", "Don't run it")], lambda: not task.over)
        if action == "run":
            self.allowed |= names
            self.to_submit.put((task, prepare))
        else:
            self.fail(task, "Not printed, because its workflow uses add-ons.")

    def open_folder(self, task, which):
        """Shows the folder that ComfyUI is in, or the one with its models or pictures."""
        folder = self.certain_installation()
        if folder and which != "folder":
            words = self.server.arguments() if self.server else []
            folder = install.part(folder, which, words)
        if folder and not os.path.isdir(folder):
            self.fail(task, "There are no pictures yet." if which == "outputs"
                      else "The models folder isn't there.")
        elif folder:
            self.end(task, "open", folder=folder)
        elif not (self.server and self.server.is_comfy()):
            self.fail(task, "The printer has no ComfyUI yet, so there is no folder to open.")
        elif is_local(self.server.host):
            self.fail(task, "It isn't certain which folder the running ComfyUI is in.")
        else:
            self.fail(task, "This ComfyUI is on another computer, so its folder can't be opened here.")

    def open_page(self, task):
        """Shows ComfyUI's own page in the browser. It has to run for that."""
        try:
            self.end(task, "open", url=self.need_server(task).address)
        except ComfyError as error:
            self.fail(task, error.text, error.detail, error.inputs)

    def regenerate(self, task, path, text=None):
        """Makes a picture again, with `text` as its prompt if there is one."""
        try:
            origin = Origin.of_picture(path)
        except (png.PngError, workflow.WorkflowError) as error:
            self.fail(task, str(error))
            return
        stem, number = origin.stem, origin.number
        if text and text != origin.text:
            places = workflow.prompt_places(origin.graph)
            if not places:
                self.fail(task, "This picture's workflow doesn't show for certain where its prompt is.")
                return
            for inputs, name in places:
                inputs[name] = text
            stem, number = workflow.file_stem(text), 1
        self.describe(task, text or origin.text, origin.stem)
        with self.lock:
            makers = [self.made_by.get(seed) for seed in workflow.seeds(origin.graph)]
            maker = next((m for m in makers if m in self.printers), None)
            if maker is None and self.printers:
                maker = max(self.printers.values(), key=lambda p: p.used).id
            task.object = maker
            if maker is not None:
                self.printer(maker)
        self.progress(task, None, "Sending")
        self.to_submit.put((task, lambda server: self.from_picture(
            server, copy.deepcopy(origin.graph), stem, number)))

    def create_printer(self, task, path):
        try:
            origin = Origin.of_picture(path)
        except (png.PngError, workflow.WorkflowError) as error:
            self.fail(task, str(error))
            return
        tag = uuid.uuid4().hex
        if not self.keep(tag, origin):
            self.fail(task, "What the new printer needs couldn't be stored.")
        elif not self.end(task, "make", gizmo="printer", tag=tag):
            self.origins.remove(tag)

    def finished(self, task, stem, number, entry, error):
        files = []
        try:
            if error:
                child = self.child
                if child and child.port == task.server.port and not child.running():
                    error = ComfyError(f"ComfyUI ended unexpectedly: {child.reason()}", child.output())
                raise error
            wanted = task.server.pictures(entry)
            if not wanted:
                raise ComfyError("ComfyUI finished without a picture.", json.dumps(entry)[:4000])
            self.progress(task, 1.0, "Fetching the picture")
            for query in wanted:
                files.append(self.store(task.server, query, stem, number))
            if self.end(task, "result", files=files, **({"caption": task.caption} if task.caption else {})):
                return
        except ComfyError as problem:
            self.fail(task, problem.text, problem.detail)
        except OSError as problem:
            self.fail(task, "The picture couldn't be stored.", str(problem))
        for path in files:   # not wanted any more, or not complete
            os.unlink(path)

    def store(self, server, query, stem, number):
        """Fetches a picture into the temp folder, under a name of our own."""
        part = os.path.join(self.temp, f".{uuid.uuid4().hex}.part")
        try:
            with open(part, "xb") as file:
                ending = server.fetch(query, file)
            while True:
                name = stem + (f" {number}" if number > 1 else "") + ending
                path = os.path.join(self.temp, name)
                try:
                    os.link(part, path)   # unlike a rename, never overwrites
                    return path
                except FileExistsError:
                    number += 1
        finally:
            if os.path.exists(part):
                os.unlink(part)

    # The end

    def stop(self):
        """Takes our jobs back and lets go of ComfyUI. Well within 2 seconds."""
        with self.lock:
            self.stopping = True
            tasks = [t for t in self.tasks.values() if t.job]
            for task in self.tasks.values():
                task.over = True
            self.lock.notify_all()
            child = self.child
        if child:
            child.stop()
        threads = [
            threading.Thread(target=self.cancel_on_server, args=(t.server, t.job, 1), daemon=True)
            for t in tasks
            if t.server.forget(t.job) and not (child and t.server.port == child.port)
        ]
        for thread in threads:
            thread.start()
        deadline = time.monotonic() + 1.2
        for thread in threads:
            thread.join(max(0, deadline - time.monotonic()))


def main():
    app = App(sys.stdout.buffer)
    while line := sys.stdin.buffer.readline(MAX_LINE):
        try:
            message = json.loads(line)
            if not isinstance(message, dict):
                continue
            if message.get("type") == "stop":
                break
            app.handle(message)
        except Exception as error:   # a bad line must not end the program
            print(f"message not understood: {error!r}", file=sys.stderr)
    app.stop()
    # Threads may still be waiting for the network; nothing they do matters now.
    sys.stderr.flush()
    os._exit(0)


if __name__ == "__main__":
    main()
