"""Builds the printer's workflow, and prepares one from a picture to be run again."""

import json
import os
import re
import secrets
import unicodedata

import models
from comfy import options_of

MAX_NODES = 2000
MAX_TYPES = 300
MAX_SEED = 2**64 - 1
FILE_PREFIX = "Halcyon"

FOLDER = os.path.join(os.path.dirname(os.path.abspath(__file__)), "workflows")
MODEL_FILE = (".safetensors", ".sft", ".ckpt", ".pt", ".pth", ".bin", ".gguf")


class WorkflowError(Exception):
    """The text is for the user."""


def is_link(value):
    """An input that comes from another node: [node, output number]."""
    return (
        isinstance(value, list) and len(value) == 2
        and isinstance(value[0], str) and type(value[1]) is int
    )


def build(text, model, settings, parts, shape="square"):
    """The default graph for a model. `parts`: (title, input, value) of its other files."""
    with open(os.path.join(FOLDER, settings.graph + ".json"), encoding="utf-8") as file:
        graph = json.load(file)
    nodes = {node["_meta"]["title"]: node["inputs"] for node in graph.values()}
    folder, name = models.split(model)
    nodes["Model"][models.LOADERS[folder][1]] = name
    for title, field, value in parts:
        nodes[title][field] = value
    nodes["Prompt"]["text"] = text
    width, height = models.sides(settings.size, shape)
    nodes["Size"].update(width=width, height=height)
    nodes["Sampler"].update(
        steps=settings.steps, cfg=settings.cfg,
        sampler_name=settings.sampler, scheduler=settings.scheduler,
    )
    if settings.guidance is not None:
        graph["11"] = {
            "class_type": "FluxGuidance", "_meta": {"title": "Guidance"},
            "inputs": {"conditioning": nodes["Sampler"]["positive"], "guidance": settings.guidance},
        }
        nodes["Sampler"]["positive"] = ["11", 0]
    return graph


def check(raw):
    """A clean copy of a workflow from a picture: only what ComfyUI needs to run it."""
    wrong = WorkflowError("The workflow in this picture is not one ComfyUI can run.")
    if not isinstance(raw, dict) or not raw or len(raw) > MAX_NODES:
        raise wrong
    graph = {}
    for name, node in raw.items():
        if not isinstance(node, dict):
            raise wrong
        kind, inputs = node.get("class_type"), node.get("inputs")
        if not isinstance(kind, str) or not 0 < len(kind) <= 200 or not isinstance(inputs, dict):
            raise wrong
        graph[name] = {"class_type": kind, "inputs": dict(inputs)}
    for node in graph.values():
        for value in node["inputs"].values():
            if is_link(value) and value[0] not in graph:
                raise wrong
    if len({node["class_type"] for node in graph.values()}) > MAX_TYPES:
        raise wrong
    return graph


def only_pictures(graph):
    """Leaves out what the saved pictures don't depend on, such as other outputs."""
    todo = [name for name, node in graph.items() if node["class_type"] == "SaveImage"]
    if not todo:
        return graph
    keep = set()
    while todo:
        name = todo.pop()
        if name not in keep:
            keep.add(name)
            todo += [v[0] for v in graph[name]["inputs"].values() if is_link(v)]
    return {name: node for name, node in graph.items() if name in keep}


def seed_inputs(graph):
    """(node, input) of every seed that is a number of its own, not linked."""
    for node in graph.values():
        for name, value in node["inputs"].items():
            if (name in ("seed", "noise_seed") or name.endswith("_seed")) and type(value) is int:
                yield node, name


def seeds(graph):
    return {node["inputs"][name] for node, name in seed_inputs(graph)}


def reseed(graph, types):
    """New seeds, each within the range its node allows. Returns them."""
    fresh = set()
    for node, name in list(seed_inputs(graph)):
        low, high = 0, MAX_SEED
        spec = types.get(node["class_type"], {}).get("input", {})
        for group in ("required", "optional"):
            entry = spec.get(group, {}) if isinstance(spec, dict) else {}
            entry = entry.get(name) if isinstance(entry, dict) else None
            if isinstance(entry, list) and len(entry) > 1 and isinstance(entry[1], dict):
                least, most = entry[1].get("min"), entry[1].get("max")
                if type(most) is int:
                    high = min(high, most)
                if type(least) is int:
                    low = max(low, least)
        value = low + secrets.randbelow(high - low + 1) if high >= low else 0
        node["inputs"][name] = value
        fresh.add(value)
    if not fresh:
        raise WorkflowError("This picture's workflow has no seed that can be changed.")
    return fresh


# Where the files of the loader nodes are: by node, the inputs and the folder.
FILES = {
    "CheckpointLoaderSimple": (("ckpt_name",), "checkpoints"),
    "UNETLoader": (("unet_name",), "diffusion_models"),
    "CLIPLoader": (("clip_name",), "text_encoders"),
    "DualCLIPLoader": (("clip_name1", "clip_name2"), "text_encoders"),
    "VAELoader": (("vae_name",), "vae"),
}


def model_files(graph):
    """The model files of a workflow, as (folder, names) for each node that loads some."""
    return list(loaders(graph).values())


def loaders(graph):
    """The same by the id of the node."""
    found = {}
    for key, node in graph.items():
        fields, folder = FILES.get(node["class_type"], ((), ""))
        names = [node["inputs"].get(f) for f in fields]
        names = [n for n in names if isinstance(n, str) and n]
        if names:
            found[key] = (folder, names)
    return found


def missing_files(graph, types):
    """Model files the workflow names that the server doesn't have."""
    missing = []
    for node in graph.values():
        spec = types[node["class_type"]].get("input")
        groups = [g for g in spec.values() if isinstance(g, dict)] if isinstance(spec, dict) else []
        for name, value in node["inputs"].items():
            if isinstance(value, str) and value.lower().endswith(MODEL_FILE):
                for group in groups:
                    options = options_of(group.get(name))
                    if options is not None and value not in options:
                        missing.append(value)
    return list(dict.fromkeys(missing))


# Where the prompt and the model of a workflow are. Only what is certain counts:
# the links are followed back from the samplers, through nodes known to pass
# their input on, to a node that takes the text or loads the model.

SAMPLERS = {   # node: (input with the prompt, input with what to avoid)
    "KSampler": ("positive", "negative"),
    "KSamplerAdvanced": ("positive", "negative"),
    "SamplerCustom": ("positive", "negative"),
    "CFGGuider": ("positive", "negative"),
    "BasicGuider": ("conditioning", None),
}
PASS_ON = {    # node: the input that each output is made from
    "FluxGuidance": ("conditioning",),
    "ConditioningSetTimestepRange": ("conditioning",),
    "ControlNetApplyAdvanced": ("positive", "negative"),
}
TEXTS = {      # node: its inputs that take the prompt
    "CLIPTextEncode": ("text",),
    "CLIPTextEncodeSDXL": ("text_g", "text_l"),
    "CLIPTextEncodeFlux": ("clip_l", "t5xxl"),
}
STRINGS = ("PrimitiveString", "PrimitiveStringMultiline")


def _samplers(graph):
    """The nodes that sample. None if one is of a kind not known here, since it
    could use another prompt or model than the known ones."""
    found = []
    for node in graph.values():
        if node["class_type"] in SAMPLERS:
            found.append(node)
        elif is_link(node["inputs"].get("positive")) and node["class_type"] not in PASS_ON:
            return None
    return found


def _conditioning_source(graph, link):
    """The name of the node at the start, whatever it is."""
    for _ in range(len(graph)):
        if not is_link(link):
            return None
        node = graph[link[0]]
        inputs = PASS_ON.get(node["class_type"])
        if inputs is None or not 0 <= link[1] < len(inputs):
            return link[0]
        link = node["inputs"].get(inputs[link[1]])
    return None


def _users(graph, name):
    """The nodes that take something from this one."""
    return {n for n, node in graph.items() for v in node["inputs"].values()
            if is_link(v) and v[0] == name}


def prompt_places(graph):
    """[(inputs, name)] of where the prompt is written, or None if not certain."""
    wanted, avoided = set(), set()
    for node in _samplers(graph) or ():
        positive, negative = SAMPLERS[node["class_type"]]
        wanted.add(_conditioning_source(graph, node["inputs"].get(positive)))
        if negative:
            avoided.add(_conditioning_source(graph, node["inputs"].get(negative)))
    if len(wanted) != 1 or wanted & avoided:
        return None
    source = wanted.pop()
    if source is None or graph[source]["class_type"] not in TEXTS:
        return None
    places = []
    for name in TEXTS[graph[source]["class_type"]]:
        inputs = graph[source]["inputs"]
        if is_link(inputs.get(name)):
            # A text in a node of its own. If that is used elsewhere too, such as
            # for what to avoid, changing it would change more than the prompt.
            origin = inputs[name][0]
            if graph[origin]["class_type"] not in STRINGS or _users(graph, origin) != {source}:
                return None
            inputs, name = graph[origin]["inputs"], "value"
        if not isinstance(inputs.get(name), str):
            return None
        places.append((inputs, name))
    if len({inputs[name] for inputs, name in places}) != 1:
        return None
    return places


def model_place(graph):
    """(folder, inputs, name) of where the model is chosen, or None if not certain."""
    loaders = {kind: folder for folder, (kind, _) in models.LOADERS.items()}
    found = set()
    for node in _samplers(graph) or ():
        link = node["inputs"].get("model")
        for _ in range(len(graph)):
            if not is_link(link) or graph[link[0]]["class_type"] in loaders:
                break
            link = graph[link[0]]["inputs"].get("model")
        found.add(link[0] if is_link(link) else None)
    # Another loader somewhere means that there is more to swap than this one.
    everywhere = {name for name, node in graph.items() if node["class_type"] in loaders}
    if len(found) != 1 or everywhere != found:
        return None
    node = graph[found.pop()]
    folder = loaders[node["class_type"]]
    field = models.LOADERS[folder][1]
    return (folder, node["inputs"], field) if isinstance(node["inputs"].get(field), str) else None


def own_file_names(graph):
    """No file name or folder from the picture reaches the server."""
    for node in graph.values():
        if "filename_prefix" in node["inputs"]:
            node["inputs"]["filename_prefix"] = FILE_PREFIX


def file_stem(text):
    """A readable file name from any text, without its ending."""
    text = unicodedata.normalize("NFC", text)
    kept = "".join(c if c.isalnum() or unicodedata.category(c)[0] == "M" or c in "'-" else " "
                   for c in text)
    stem = ""
    for word in kept.split():
        longer = f"{stem} {word}".strip()
        if len(longer) > 60 or len(longer.encode()) > 180:
            break
        stem = longer
    if not stem:
        stem = "".join(kept.split())[:40].encode()[:150].decode("utf-8", "ignore")
    stem = stem.strip(" -'")
    return stem[:1].upper() + stem[1:] if stem else "Picture"


def next_name(path):
    """For a picture made again: its own name and the number to go on with."""
    stem = os.path.splitext(os.path.basename(path))[0]
    found = re.fullmatch(r"(.*\S) (\d{1,4})", stem)
    if found:
        return file_stem(found[1]), int(found[2]) + 1
    return file_stem(stem), 2
