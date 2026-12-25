"""A model file that was connected to the printer: which of ComfyUI's models it
is, what is in it, and linking it into ComfyUI's folder."""

import json
import os
import stat

import models

MAX_HEADER = 16 * 1024 * 1024
# Where ComfyUI looks for models of each kind, below its own folder.
FOLDERS = {
    models.CHECKPOINTS: ("checkpoints",),
    models.DIFFUSION: ("diffusion_models", "unet"),
}


class FileError(Exception):
    """The text is for the user."""


def check(path):
    try:
        info = os.stat(path)
    except (OSError, ValueError) as error:
        raise FileError("The model file is gone or can't be read.") from error
    if not stat.S_ISREG(info.st_mode):
        raise FileError("That is not a model file.")
    if not path.lower().endswith((".safetensors", ".ckpt")):
        raise FileError("Only .safetensors and .ckpt files can be connected as a model.")


def _on_disk(root, model):
    """The files a listed model can be. Names come from the server, so they are
    only used to compare, and only below the model folders."""
    folder, name = models.split(model)
    parts = name.replace("\\", "/").split("/")
    if ".." in parts or "" in parts or "\0" in name:
        return
    for below in FOLDERS[folder]:
        candidate = os.path.join(root, "models", below, *parts)
        if os.path.exists(candidate):
            yield candidate


def find(path, listed, root):
    """The listed model that this file is, or None. `root`: the installation, if known."""
    if root:
        for model in listed:
            if any(os.path.samefile(candidate, path) for candidate in _on_disk(root, model)):
                return model
    same = [m for m in listed if models.base(m) == os.path.basename(path)]
    if len(same) > 1:
        raise FileError("ComfyUI has several models with this name. Choose one from the list.")
    if same and root:
        found = list(_on_disk(root, same[0]))
        if found and all(os.path.getsize(f) != os.path.getsize(path) for f in found):
            raise FileError("ComfyUI has a different model with the same name.")
    return same[0] if same else None


def _header(path, unclear):
    """What the file says about itself, and what is in it. Reads only the header,
    whose layout the safetensors format defines: its length, then JSON."""
    with open(path, "rb") as file:
        size = int.from_bytes(file.read(8), "little")
        if not 2 <= size <= min(MAX_HEADER, os.path.getsize(path) - 8):
            raise unclear
        raw = file.read(size)
    try:
        header = json.loads(raw)
    except (ValueError, RecursionError) as error:
        raise unclear from error
    if not isinstance(header, dict):
        raise unclear
    return header.pop("__metadata__", None), header


def inside(root, model):
    """(architecture a listed model states, the shape of each tensor by its name).
    None if it can't be read."""
    for path in _on_disk(root, model):
        if path.lower().endswith((".safetensors", ".sft")):
            try:
                about, header = _header(path, FileError())
            except (FileError, OSError):
                continue
            return _stated(about), _shapes(header)
    return None


def _stated(about):
    stated = about.get("modelspec.architecture") if isinstance(about, dict) else None
    return stated if isinstance(stated, str) else None


def _shapes(header):
    return {name: t.get("shape") for name, t in header.items() if isinstance(t, dict)}


def inspect(path):
    """(folder it belongs in, architecture it states, the shape of each tensor)."""
    unclear = FileError("It isn't clear what kind of model this file is, so it can't be linked.")
    about, header = _header(path, unclear)
    names = list(header)

    def has(*starts):
        return any(name.startswith(starts) for name in names)

    if any("lora_" in name or ".lora" in name for name in names):
        raise FileError("This file is a LoRA, an addition to a model, not a model.")
    network = has("model.diffusion_model.")
    encoder = has("cond_stage_model.", "conditioner.", "text_encoders.")
    decoder = has("first_stage_model.", "vae.")
    bare = has("double_blocks.", "transformer_blocks.", "context_refiner.", "cap_embedder.", "net.")
    stated = _stated(about)
    if network and encoder and decoder:
        return models.CHECKPOINTS, stated, _shapes(header)
    if (network or bare) and not encoder and not decoder:
        return models.DIFFUSION, stated, _shapes(header)
    raise unclear


def destination(path, root, folder):
    """Where the link would go."""
    for below in FOLDERS[folder]:
        parent = os.path.join(root, "models", below)
        if os.path.isdir(parent):
            target = os.path.join(parent, os.path.basename(path))
            if os.path.lexists(target):
                raise FileError(f"There is already a file with this name in ComfyUI's {below} folder.")
            return target
    raise FileError(f"ComfyUI has no {FOLDERS[folder][0]} folder to link the model into.")


def link(path, target):
    try:
        os.symlink(os.path.abspath(path), target)   # fails if anything is there
    except OSError as error:
        raise FileError("The model could not be linked into ComfyUI's folder.") from error


def unlink(path, target):
    """Takes back a link made just now, and nothing else."""
    try:
        if os.readlink(target) == os.path.abspath(path):
            os.unlink(target)
    except OSError:
        pass
