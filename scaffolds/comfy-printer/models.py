"""The kinds of model this printer has a graph for, and the settings of each.

A model is named by the folder ComfyUI keeps it in and its name there:
`checkpoints/sd_xl_base_1.0.safetensors` (one file with everything in it) or
`diffusion_models/z_image_turbo_bf16.safetensors` (its text encoder and decoder
are files of their own). Its kind is told from its name, or else from what the
file says about itself or has in it. What isn't recognised is said to be so.
"""

import re
from typing import NamedTuple

CHECKPOINTS, DIFFUSION = "checkpoints", "diffusion_models"
# Which node loads the models of a folder, by which input.
LOADERS = {
    CHECKPOINTS: ("CheckpointLoaderSimple", "ckpt_name"),
    DIFFUSION: ("UNETLoader", "unet_name"),
}


class Settings(NamedTuple):
    graph: str               # a file in workflows/
    size: int
    steps: int
    cfg: float
    sampler: str = "euler"
    scheduler: str = "normal"
    guidance: float | None = None   # only for FLUX dev, by a node of its own


# Those for FLUX, Z-Image, Qwen-Image and Anima follow ComfyUI's documentation and
# templates, the others are common values for these models.
FAMILIES = {
    "sd15": ("Stable Diffusion 1.5", Settings("checkpoint", 512, 25, 7.0)),
    "sd2": ("Stable Diffusion 2", Settings("checkpoint", 768, 25, 7.0)),
    "sdxl": ("SDXL", Settings("checkpoint", 1024, 25, 6.0)),
    "sd3": ("Stable Diffusion 3", Settings("checkpoint", 1024, 28, 4.5, "euler", "sgm_uniform")),
    "flux-dev": ("FLUX.1 dev", Settings("checkpoint", 1024, 20, 1.0, "euler", "simple", 3.5)),
    "flux-schnell": ("FLUX.1 schnell", Settings("checkpoint", 1024, 4, 1.0, "euler", "simple")),
    "z-image": ("Z-Image", Settings("z-image", 1024, 25, 4.0, "res_multistep", "simple")),
    "z-image-turbo": ("Z-Image Turbo", Settings("z-image", 1024, 8, 1.0, "res_multistep", "simple")),
    "qwen-image": ("Qwen-Image", Settings("qwen-image", 1328, 20, 4.0, "euler", "simple")),
    "anima": ("Anima", Settings("anima", 1024, 30, 4.0, "euler", "simple")),
}
# What a checkpoint of unknown kind can be set to, first the one assumed.
CHOICES = ("sdxl", "sd15", "sd3", "flux-dev", "flux-schnell")
# The same for a Z-Image model that doesn't say which of the two it was made from.
Z_IMAGES = ("z-image-turbo", "z-image")

# The shapes a picture can have, first the usual one.
SHAPES = (("square", "Square"), ("portrait", "Portrait"), ("landscape", "Landscape"))
# The short and long side of one that isn't square, by the side of the square
# one: common sizes, with not many more pixels, as the models do best with those.
SIDES = {512: (512, 768), 768: (640, 960), 1024: (832, 1216), 1328: (1056, 1584)}


def sides(size, shape):
    """Width and height of a picture."""
    short, long = SIDES[size]
    return {"portrait": (short, long), "landscape": (long, short)}.get(shape, (size, size))


_AE = r"^ae\b|\bae$|flux.*vae|vae.*flux|z ?image.*vae"
# The further files a graph needs: title in the graph, input, node that lists
# them, what the name looks like, and what to call it.
PARTS = {
    "checkpoint": (),
    "flux": (
        ("Encoder", "clip_name1", "DualCLIPLoader", r"\bclip l\b", "the text encoder clip_l"),
        ("Encoder", "clip_name2", "DualCLIPLoader", r"\bt5 ?xxl", "the text encoder t5xxl"),
        ("Decoder", "vae_name", "VAELoader", _AE, "the decoder ae"),
    ),
    "z-image": (
        ("Encoder", "clip_name", "CLIPLoader", r"qwen ?3 4b", "the text encoder qwen_3_4b"),
        ("Decoder", "vae_name", "VAELoader", _AE, "the decoder ae"),
    ),
    "qwen-image": (
        ("Encoder", "clip_name", "CLIPLoader", r"qwen ?2 5 vl", "the text encoder qwen_2.5_vl_7b"),
        ("Decoder", "vae_name", "VAELoader", r"qwen ?image.*vae", "the decoder qwen_image_vae"),
    ),
    "anima": (
        ("Encoder", "clip_name", "CLIPLoader", r"qwen ?3 0?6b", "the text encoder qwen_3_06b_base"),
        ("Decoder", "vae_name", "VAELoader", r"qwen ?image.*vae", "the decoder qwen_image_vae"),
    ),
}

# (pattern, what it is). The name is lower case, its separators are spaces.
UNFIT = [
    (r"inpaint(ing)?|\bfill\b|outpaint", "is made for filling in parts of a picture"),
    (r"refiner", "only refines the pictures of another model"),
    (r"pix2pix|kontext|\bedit\b|layered", "changes a picture and needs one to start from"),
    (r"upscal", "enlarges pictures and needs one to start from"),
    (r"control ?net|\bflux ?1? (dev |schnell )?(canny|depth|redux)\b", "needs a picture to start from"),
    (r"\bsvd\b|\bwan ?2|\bltxv?\b|mochi|cosmos|hunyuan ?video|animatediff|video",
     "makes videos, not pictures"),
    (r"stable audio|\bace step\b|audio", "makes sound, not pictures"),
    (r"zero123|hunyuan ?3d|trellis|\bsv3d\b", "makes 3D objects, not pictures"),
    (r"\bflux ?[23]\b|klein|qwen ?image 2 \d|lumina|hidream|chroma|aura ?flow|pixart|cascade|"
     r"kolors|hunyuan|omnigen|\bsana\b", "needs a workflow this printer doesn't have"),
]
OWN_FILES = r"qwen|z ?image"    # all in one file, these need other settings than separately
FAST = r"lightning|turbo|hyper|\blcm\b|\bdmd2?\b"


class Unfit(Exception):
    """There is no graph for this model. The text is for the user."""


def split(model):
    """(folder, name). The name may have further folders in it."""
    folder, _, name = model.partition("/")
    return folder, name


def base(name):
    return re.split(r"[/\\]", name)[-1]


def label(model):
    """A short name: without folders and ending."""
    short = re.sub(r"\.(safetensors|sft|ckpt|pth?|bin|gguf)$", "", base(model), flags=re.I)
    short = "".join(c for c in short if c.isprintable())
    return short[:80] or "Unnamed model"


def plain(name):
    return re.sub(r"[\s_\-.]+", " ", label(name).lower()).strip()


def check(model):
    """Raises Unfit if the name alone says that there is no graph for it."""
    words = plain(model)
    for pattern, what in UNFIT:
        if re.search(pattern, words):
            raise Unfit(f"{label(model)} {what}, so this printer can't use it.")
    if split(model)[0] == CHECKPOINTS and re.search(OWN_FILES, words):
        raise Unfit(f"{label(model)} needs a workflow this printer doesn't have.")


def family(model, architecture=None):
    """The model's family, or None if it can't be told.

    `architecture` is `modelspec.architecture` from the file's own description.
    """
    check(model)
    folder, words = split(model)[0], plain(model)
    if folder == DIFFUSION:
        table = (
            # Often shortened to ZIT and ZIB, for turbo and base.
            (r"z ?image.*turbo|\bzit(?![a-uw-z])", "z-image-turbo"),
            (r"z ?image|\bzib(?![a-uw-z])", "z-image"), (r"anima\b", "anima"),
            (r"qwen ?image", "qwen-image"),
            (r"flux.*schnell", "flux-schnell"), (r"\bflux ?1|flux.*dev", "flux-dev"),
        )
    else:
        table = (
            (r"schnell", "flux-schnell"), (r"flux", "flux-dev"),
            (r"\bsd ?3|stable diffusion ?3", "sd3"),
            (r"xl(?![a-z])|\bpony|illustrious|\bnoob", "sdxl"),
            (r"\bsd ?2|\bv2 1\b|\b768 v\b|stable diffusion v?2|^sd turbo", "sd2"),
            (r"\bsd ?1|(?<![0-9])v?1 [45]\b|stable diffusion v?1", "sd15"),
        )
    for pattern, found in table:
        if re.search(pattern, words):
            return found
    if architecture:
        kind = architecture.lower()
        if "/" in kind and not kind.endswith("/checkpoint"):
            raise Unfit(f"{label(model)} is not a complete picture model, so this printer can't use it.")
        if re.search(r"refiner|inpaint|video|audio|edit|kontext", kind):
            raise Unfit(f"{label(model)} needs a workflow this printer doesn't have.")
        table = (("flux-1-schnell", "flux-schnell"), ("flux-1", "flux-dev"))
        if folder == CHECKPOINTS:
            table += (("stable-diffusion-xl", "sdxl"), ("stable-diffusion-v1", "sd15"),
                      ("stable-diffusion-v2", "sd2"), ("stable-diffusion-v3", "sd3"))
        for start, found in table:
            if kind.startswith(start):
                return found
    return None


def inside(tensors):
    """(family, whether that is certain) by what is in a model file: the shape of
    each tensor by its name. (None, False) if it can't be told."""
    names = {re.sub(r"^(model\.diffusion_model|net)\.", "", n): shape for n, shape in tensors.items()}

    def has(start):
        return any(n.startswith(start) for n in names)

    def takes(name):
        shape = names.get(name)
        return shape[1] if isinstance(shape, list) and len(shape) > 1 else None

    if has("cap_embedder.") and takes("cap_embedder.1.weight") == 2560:
        return Z_IMAGES[0], False
    if has("llm_adapter.") and has("blocks.0.mlp.layer1."):
        return "anima", True
    # Those with more inputs, such as for filling in, need more than a prompt.
    if has("double_blocks.") and has("vector_in.") and takes("img_in.weight") == 64:
        return ("flux-dev" if has("guidance_in.") else "flux-schnell"), True
    if takes("input_blocks.0.0.weight") == 4 and not any("time_stack" in n for n in names):
        if has("conditioner.embedders.1."):
            return "sdxl", True
        if has("cond_stage_model.transformer."):
            return "sd15", True
        if has("cond_stage_model.model."):
            return "sd2", True
    return None, False


def settings(model, kind):
    """The settings for a model of this family."""
    folder, words = split(model)[0], plain(model)
    found = FAMILIES[kind][1]
    if folder == DIFFUSION:
        if kind.startswith("flux"):
            return found._replace(graph="flux")
        if kind == "qwen-image" and "distill" in words:
            return found._replace(steps=15, cfg=1.0)
        return found
    if kind in ("sd15", "sd2", "sdxl") and re.search(FAST, words):
        # Few steps and hardly any guidance; the name often says how many steps.
        if words.startswith(("sd xl turbo", "sdxl turbo", "sd turbo")):
            return found._replace(size=512, steps=4, cfg=1.0)
        named = re.search(r"\b(\d{1,2}) ?steps?\b", words)
        steps = int(named[1]) if named and 1 <= int(named[1]) <= 16 else 8
        sampler = "lcm" if re.search(r"\blcm\b|\bdmd", words) else "euler"
        return found._replace(steps=steps, cfg=1.0, sampler=sampler, scheduler="sgm_uniform")
    return found
