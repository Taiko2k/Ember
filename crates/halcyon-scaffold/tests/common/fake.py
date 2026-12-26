"""A fake scaffold for the tests. The first argument is how it behaves as a program; what it does with a job
depends on the menu item, or on the text said to its gizmo."""
import json
import os
import signal
import subprocess
import sys
import time

mode = sys.argv[1] if len(sys.argv) > 1 else "good"
state = {}
log = None


def say(**message):
    print(json.dumps(message), flush=True)


def server(kind):
    """A long-lived child, which notes its process id."""
    kwargs = {"start_new_session": True} if kind != "group" else {}
    child = subprocess.Popen(["sleep", "300"], stdout=subprocess.DEVNULL, **kwargs)
    with open(os.path.join(state["data"], "pids"), "a") as f:
        f.write(f"{child.pid}\n{os.getpid()}\n")


def work(message):
    job, temp = message["job"], message["temp"]
    item = message.get("item") or message.get("text") or "ok"
    path = os.path.join(temp, "result.txt")
    if item == "ok":
        with open(path, "w") as f:
            json.dump(message, f)
        say(type="progress", job=job, fraction=0.5, text="Half\x07way", label="A fox")
        say(type="progress", job=job, fraction=None, text="Waiting")
        say(type="result", job=job, files=[path], text="A remark", caption="a red\nfox\a")
        say(type="error", job=job, text="after the end")
    elif item == "outside":
        say(type="result", job=job, files=["/etc/passwd"])
    elif item == "dots":
        say(type="result", job=job, files=[temp + "/../../../../../../../../../../etc/passwd"])
    elif item == "link":
        os.symlink("/etc/passwd", path)
        say(type="result", job=job, files=[path])
    elif item == "fifo":
        os.mkfifo(path)
        say(type="result", job=job, files=[path])
    elif item == "nothing-there":
        say(type="result", job=job, files=[path])
    elif item == "itself":
        say(type="result", job=job, files=[state["temp"]])
    elif item == "folder":
        os.mkdir(path)
        say(type="result", job=job, files=[path])
    elif item == "noise":
        print("hello, I am noise")
        print("{broken json")
        print("[1, 2]\n\n{}")
        print("x" * 3_000_000)
        sys.stdout.flush()
        sys.stdout.buffer.write(b"\xff\xfe\x00\n")
        sys.stdout.flush()
        say(type="dance", job=job)
        say(type="result", job="job-1", files=[])
        say(type="progress", job=12)
        say(type="result", job=job, files=[], surprise={"a": 1})
    elif item == "crash":
        print("the reason", file=sys.stderr, flush=True)
        os._exit(3)
    elif item in ("group", "session"):
        server(item)
        say(type="progress", job=job, fraction=None, text="server")
    elif item == "session-crash":
        server("session")
        os.kill(os.getpid(), signal.SIGKILL)
    elif item == "make":
        say(type="make", job=job, gizmo="other", tag="t")
        say(type="make", job=job, gizmo="printer", tag="x" * 5000)
        say(type="make", job=job, gizmo="printer", tag="same as this")
        say(type="make", job=job, gizmo="printer", tag="again")
    elif item == "page":
        for url in ("file:///etc/passwd", "ssh://host", "http://", "http://a b", "-x", "http://127.0.0.1:1/a?b=1"):
            say(type="open", job=job, url=url)
        say(type="result", job=job, files=[])
    elif item in ("open", "open-spoken"):
        say(type="open", job=job, folder="relative")
        say(type="open", job=job, folder="/not/there")
        say(type="open", job=job, folder=__file__)
        say(type="open", job=job, folder=os.path.dirname(os.path.abspath(__file__)))
        say(type="open", job=job, folder="/")
        say(type="result", job=job, files=[])
    elif item == "memory":
        state["asks"] = job
        say(type="memory", ask="m1", need=5 << 30, what="A\amodel")
    elif item == "unset":
        say(type="error", job=job, text="", inputs=["prompt", "prompt", "nonsense", "model"])
    elif item == "make-spoken":
        say(type="make", job=job, gizmo="printer", tag="no")
        say(type="result", job=job, files=[])
    # Anything else is only started.


if mode == "silent":
    time.sleep(300)
if mode == "dead":
    sys.exit(1)

for line in sys.stdin:
    message = json.loads(line)
    kind = message["type"]
    if kind == "start":
        state = message
        log = open(os.path.join(state["data"], "log"), "a")
        say(type="ready")
    else:
        log.write(line)
        log.flush()
    if kind == "applies":
        if message["item"] == "ok":
            yes = message["files"][0].endswith(".png")
            say(type="applies", ask=message["ask"], yes=yes, **({"text": "a red\nfox\a"} if yes else {}))
    elif kind in ("menu", "spoken", "run"):
        work(message)
    elif kind == "memory":
        say(type="release", ask=message["ask"])
        say(type="error", job=state["asks"], text=f"{message['ok']} {message['text']}")
    elif kind == "free":
        say(type="freed")
    elif kind == "cancel":
        if mode != "stubborn":
            say(type="result", job=message["job"], files=[])
            say(type="error", job=message["job"], text="Cancelled")
    elif kind == "input" and message["input"] == "home" and "files" in message:
        say(type="set", object=message["object"], input="home", files=message["files"] + ["/etc/passwd"])
        say(type="set", object=message["object"], input="home", files=message["files"])
        say(type="set", object=message["object"], input="home")
    elif kind == "agent" and message["state"] == "started":
        say(type="progress", job=None, object=message["object"], fraction=0.25, text="Setting up")
        say(type="progress", job=None, object=message["object"], fraction=None, text="")
        say(type="progress", job=None, object="nobody", fraction=None, text="x")
        say(type="progress", job=None, fraction=None, text="x")
        say(type="withdraw", ask="q")
        say(type="withdraw", ask="q")
        say(type="question", ask="q2", object=message["object"], title="Still?")
    elif kind == "agent" and message["state"] == "done":
        say(type="needs", object=message["object"], input="home")
        say(type="progress", job=None, object=message["object"], fraction=None, text="Starting")
        say(type="question", ask="q3", object=None, title="Open")
    elif kind == "gizmo" and message["state"] == "taken":
        thing = message["object"]
        say(type="options", object=thing, options=[{"id": "model", "label": "Model", "choices": [
            {"id": "a/b.safetensors", "label": "B"}], "chosen": None}])
        if "tag" in message:
            say(type="set", object=thing, input="prompt", text=message["tag"])
        say(type="set", object=thing, input="model", text="not a text input")
        say(type="set", object="nobody", input="prompt", text="x")
        say(type="set", object=thing, input="prompt", text="x" * 70_000)
        say(type="needs", object=thing, input="nonsense", text="x")
        say(type="needs", object=thing, input="home", text="Where is it?", actions=[
            {"id": "setup", "label": "Agent\nsetup"}, {"id": "setup", "label": "Twice"}, {"id": "", "label": "x"},
            {"id": "2", "label": "y" * 100}, {"id": "3", "label": "3"}, {"id": "4", "label": "4"},
            {"id": "5", "label": "5"}])
    elif kind == "action":
        say(type="needs", object=message["object"])
        say(type="agent", object=message["object"], task="Set it up")
        say(type="question", ask="q", object=message["object"], title="Sure?", fields=[{"id": "f", "label": "F"}],
            actions=[{"id": "yes", "label": "Yes"}])
    elif kind == "stop" and mode != "stubborn":
        break
if mode == "stubborn":
    time.sleep(300)
