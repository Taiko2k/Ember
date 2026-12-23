"""Converts images to PNG, JPEG and JPEG XL. See README.md for how it should behave.

Speaks Underworld's scaffold protocol: one JSON object per line on stdin and stdout. The main thread only reads
messages; a second one converts, one image after the other. Uses ImageMagick, and cjxl and djxl for JPEG XL.
"""

import collections
import filecmp
import json
import os
import queue
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import zlib

FORMATS = {"png": ("PNG", ".png"), "jpeg": ("JPEG", ".jpg"), "jxl": ("JPEG XL", ".jxl")}
JPEG_QUALITY = "92"
# 1 is what libjxl calls visually lossless.
JXL_DISTANCE = "1"
# An image can be tiny on disk and enormous when it is opened.
MAX_PIXELS = 300_000_000
MAX_JPEG_SIDE = 65_500
# Seconds for one program.
TIME_LIMIT = 180
LIMITS = ["-limit", "memory", "2GiB", "-limit", "map", "4GiB", "-limit", "disk", "8GiB", "-limit", "width", "200KP",
          "-limit", "height", "200KP"]
# Things ImageMagick only warns about, although part of the picture is missing.
DAMAGED = ("premature", "corrupt", "truncat", "unexpected end", "insufficient image data", "unable to read image data")


class Problem(Exception):
    """Something the user is told; `detail` is for finding the cause."""

    def __init__(self, text, detail=""):
        super().__init__(text)
        self.text = text
        self.detail = detail


class Cancelled(Exception):
    pass


output_lock = threading.Lock()


def say(**message):
    with output_lock:
        try:
            print(json.dumps(message), flush=True)
        except (BrokenPipeError, ValueError):
            pass


class Job:
    def __init__(self, message, temp):
        self.id = message["job"]
        self.choice = message.get("choice")
        self.files = message.get("files") or []
        self.temp = message.get("temp") or temp
        self.cancelled = threading.Event()
        self.lock = threading.Lock()
        self.started = False
        self.ended = False

    def end(self, **message):
        """Sends the last message about this job, once."""
        with self.lock:
            if self.ended:
                return
            self.ended = True
        say(job=self.id, **message)

    def progress(self, fraction, text):
        if not self.ended and not self.cancelled.is_set():
            say(type="progress", job=self.id, fraction=fraction, text=text)


def run(job, folder, *command):
    """Runs a program in `folder` until it ends, takes too long or the job is cancelled. Returns whether it
    worked, its output and its errors."""
    if job.cancelled.is_set():
        raise Cancelled
    # Large images are kept in files: those go to the folder that is deleted, whatever happens. The graphics
    # card is busy with other things.
    environment = {**os.environ, "MAGICK_TEMPORARY_PATH": folder, "TMPDIR": folder, "MAGICK_OCL_DEVICE": "OFF",
                   "LC_ALL": "C.UTF-8"}
    process = subprocess.Popen(command, cwd=folder, env=environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, encoding="utf-8", errors="replace")
    ended = threading.Event()
    late = False

    def watch():
        nonlocal late
        waited = 0.0
        while not ended.is_set():
            if job.cancelled.wait(0.25):
                break
            waited += 0.25
            if waited >= TIME_LIMIT:
                late = True
                break
        else:
            return
        # Nothing to be tidied up by the program, so it needs no time for that.
        process.kill()

    threading.Thread(target=watch, daemon=True).start()
    errors = collections.deque(maxlen=30)
    reader = threading.Thread(target=lambda: errors.extend(line[:500].rstrip() for line in process.stderr), daemon=True)
    reader.start()
    output = process.stdout.read()
    code = process.wait()
    ended.set()
    reader.join(2)
    process.stdout.close()
    process.stderr.close()
    if job.cancelled.is_set():
        raise Cancelled
    if late:
        raise Problem("The conversion took too long.")
    errors = "\n".join(errors)
    if "No space left" in errors:
        raise Problem("There is not enough space on the disk.", errors)
    return code == 0, output, errors


# --- Looking at an image ---


def kind_of(path):
    """The format as ImageMagick calls it, from the content: names lie, and some formats are programs."""
    with open(path, "rb") as f:
        head = f.read(32)
    if head.startswith(b"\x89PNG\r\n\x1a\n"):
        return "PNG"
    if head.startswith(b"\xff\xd8\xff"):
        return "JPEG"
    if head.startswith((b"\xff\x0a", b"\0\0\0\x0cJXL \r\n\x87\n")):
        return "JXL"
    if head.startswith((b"GIF87a", b"GIF89a")):
        return "GIF"
    if head.startswith(b"RIFF") and head[8:12] == b"WEBP":
        return "WEBP"
    if head.startswith((b"II*\0", b"MM\0*", b"II+\0", b"MM\0+")):
        return "TIFF"
    if head.startswith(b"BM"):
        return "BMP"
    if head[4:8] == b"ftyp":
        brands = head[8:12] + head[16:32]
        if b"avif" in brands or b"avis" in brands:
            return "AVIF"
        if any(b in brands for b in (b"heic", b"heix", b"hevc", b"hevx", b"mif1", b"msf1")):
            return "HEIC"
    return None


def animation_frames(path):
    """Number of frames of an animated PNG, which ImageMagick takes for an ordinary one; else 1."""
    with open(path, "rb") as f:
        f.seek(8)
        while len(head := f.read(8)) == 8:
            length, kind = struct.unpack(">I4s", head)
            if kind == b"acTL":
                return max(1, struct.unpack(">I", f.read(4))[0])
            if kind == b"IDAT":
                break
            f.seek(length + 4, 1)
    return 1


def clean_exif(data):
    """EXIF data that fits an image that was turned upright: orientation 1 and no thumbnail, which would still
    lie on its side. None if it can't be understood."""
    data = bytearray(data)
    base = 6 if data.startswith(b"Exif\0\0") else 0
    order = {b"II": "<", b"MM": ">"}.get(bytes(data[base:base + 2]))
    if not order:
        return None

    def entries(at):
        count, = struct.unpack_from(order + "H", data, base + at)
        return [(base + at + 2 + 12 * i) for i in range(count)], base + at + 2 + 12 * count

    try:
        first, = struct.unpack_from(order + "I", data, base + 4)
        tags, end = entries(first)
        for tag in tags:
            if struct.unpack_from(order + "HH", data, tag) == (0x0112, 3):
                struct.pack_into(order + "H", data, tag + 8, 1)
        second, = struct.unpack_from(order + "I", data, end)
        if second:
            found = {}
            for tag in entries(second)[0]:
                name, _, _, value = struct.unpack_from(order + "HHII", data, tag)
                found[name] = value
            start, length = base + found.get(0x0201, 0), found.get(0x0202, 0)
            if start > base and start + length <= len(data):
                data[start:start + length] = bytes(length)
            struct.pack_into(order + "I", data, end, 0)
    except struct.error:
        return None
    return bytes(data)


# --- Converting ---


def need(*programs):
    missing = [p for p in programs if not shutil.which(p)]
    if missing:
        raise Problem(f"JPEG XL needs {' and '.join(missing)}, which is not installed.",
                      "They belong to libjxl; the package is called libjxl, libjxl-tools or jxl-utils.")


def convert_one(job, path, choice, folder):
    """Converts one image in an empty `folder`. Returns the path of the result and remarks for the user."""
    if not os.path.isfile(path):
        raise Problem("The image is no longer there.")
    try:
        kind = kind_of(path)
    except OSError as error:
        raise Problem("The image can't be read.", str(error)) from error
    if kind is None:
        raise Problem("This kind of image can't be converted.")
    label, extension = FORMATS[choice]
    if kind == {"png": "PNG", "jpeg": "JPEG", "jxl": "JXL"}[choice]:
        raise Problem(f"This already is a {label} image.")
    if choice == "jxl":
        need("cjxl")
    if kind == "JXL":
        need("djxl")
    # ImageMagick reads a meaning into names, such as "msl:x" or "a[0].png". It only ever sees this one.
    os.symlink(os.path.abspath(path), os.path.join(folder, "source"))
    out = os.path.join(folder, "out" + extension)
    notes = []

    if kind == "JPEG" and choice == "jxl":
        if jpeg_to_jxl(job, folder):
            return out, notes
        notes.append("The JPEG couldn't be kept exactly, so it was compressed again.")
    if kind == "JXL":
        if choice == "jpeg":
            good, _, _ = run(job, folder, "djxl", "source", "out.jpg", "--reconstruct_jpeg", "--quiet")
            if good:
                return out, notes
        good, _, errors = run(job, folder, "djxl", "source", "decoded.png", "--output_format=apng", "--quiet")
        if not good:
            raise Problem("The image is damaged or can't be read.", errors)
        kind, name, turned = "PNG", "decoded.png", True
    else:
        # The readers of these formats turn the picture themselves, whatever the EXIF data says.
        name, turned = "source", kind in ("HEIC", "AVIF")

    info = look_at(job, folder, kind, name)
    frames = info["frames"]
    if kind == "PNG":
        frames = animation_frames(os.path.join(folder, name))
    if frames > 1:
        what = {"TIFF": "pages", "HEIC": "pictures"}.get(kind, "frames")
        notes.append(f"Only the first of {frames} {what} was converted.")
    if choice == "jpeg" and max(info["width"], info["height"]) > MAX_JPEG_SIDE:
        raise Problem("This image is too large for JPEG.")

    steps = []
    if kind in ("GIF", "WEBP"):
        # The first frame may be only a part of the picture.
        steps += ["-coalesce"]
    steps += ["-orient", "TopLeft"] if turned else ["-auto-orient"]
    steps += ["+repage"]
    if info["colours"] == "CMYK":
        steps += ["-colorspace", "sRGB", "+profile", "icc"]
        notes.append("It was made for print, so its colours may look a little different.")
    if choice == "jpeg":
        steps += ["-background", "white", "-alpha", "remove", "-alpha", "off", "-quality", JPEG_QUALITY,
                  "-sampling-factor", "4:4:4", "JPEG:out.jpg"]
    else:
        if info["depth"] > 8:
            steps += ["-define", "png:bit-depth=16"]
        steps += ["-define", "png:exclude-chunks=date,time"]
        steps += ["PNG:out.png"] if choice == "png" else ["-define", "png:compression-level=1", "PNG:middle.png"]
    good, _, errors = run(job, folder, "magick", *LIMITS, f"{kind}:{name}[0]", *steps)
    refuse_damaged(good, errors)
    clean_file(os.path.join(folder, "middle.png") if choice == "jxl" else out)
    if choice == "jxl":
        good, _, errors = run(job, folder, "cjxl", "middle.png", "out.jxl", "-d", JXL_DISTANCE, "--quiet")
        if not good:
            raise Problem("The image couldn't be converted to JPEG XL.", errors)
    return out, notes


def look_at(job, folder, kind, name):
    # One line for each frame or page.
    good, text, errors = run(job, folder, "magick", *LIMITS, "-ping", f"{kind}:{name}", "-format",
                             "%w %h %z %[colorspace]\n", "info:")
    lines = [line.split() for line in text.splitlines() if len(line.split()) == 4]
    if not lines:
        refuse_damaged(good, errors)
        raise Problem("The image is damaged or can't be read.", errors)
    width, height, depth = map(int, lines[0][:3])
    if width * height > MAX_PIXELS:
        raise Problem(f"This image is too large: {width} × {height}.")
    return {"width": width, "height": height, "depth": depth, "colours": lines[0][3], "frames": len(lines)}


def refuse_damaged(good, errors):
    if "no decode delegate" in errors or "no encode delegate" in errors:
        raise Problem("ImageMagick on this computer doesn't know this format.", errors)
    if not good or any(word in errors.lower() for word in DAMAGED):
        raise Problem("The image is damaged or can't be read.", errors)


def clean_file(path):
    """Cleans the EXIF data in a PNG or JPEG file that ImageMagick wrote. Its length stays the same."""
    with open(path, "r+b") as f:
        png = f.read(2) == b"\x89P"
        f.seek(8 if png else 2)
        while len(head := f.read(8 if png else 4)) == (8 if png else 4):
            length, kind = struct.unpack(">I4s", head) if png else struct.unpack(">2sH", head)[::-1]
            if kind in (b"IDAT", b"\xff\xda"):
                return
            length += 0 if png else -2
            start = f.tell()
            if kind == b"eXIf" or kind == b"\xff\xe1" and f.read(6) == b"Exif\0\0":
                f.seek(start)
                data = clean_exif(f.read(length)) or bytes(length)
                f.seek(start)
                f.write(data)
                if png:
                    f.write(struct.pack(">I", zlib.crc32(kind + data)))
                return
            f.seek(start + length + (4 if png else 0))


def jpeg_to_jxl(job, folder):
    """Packs a JPEG as it is, and makes sure that it can be unpacked to the same file."""
    good, _, _ = run(job, folder, "cjxl", "source", "out.jxl", "--lossless_jpeg=1", "--quiet")
    if good and shutil.which("djxl"):
        good, _, _ = run(job, folder, "djxl", "out.jxl", "back.jpg", "--reconstruct_jpeg", "--quiet")
        good = good and filecmp.cmp(os.path.join(folder, "source"), os.path.join(folder, "back.jpg"), shallow=False)
    return good


def result_name(path, extension):
    stem = os.path.splitext(os.path.basename(path))[0]
    stem = "".join(c for c in stem if c.isprintable()).strip(" .") or "image"
    # File systems count bytes, not letters.
    return stem.encode("utf-8", "ignore")[:200].decode("utf-8", "ignore") + extension


def free_path(folder, name):
    stem, extension = os.path.splitext(name)
    path, count = os.path.join(folder, name), 2
    while os.path.lexists(path):
        path, count = os.path.join(folder, f"{stem} {count}{extension}"), count + 1
    return path


def convert(job):
    if job.choice not in FORMATS:
        raise Problem("This format doesn't exist.")
    if not job.files:
        raise Problem("There is no image to convert.")
    results, notes = [], []
    done = False
    try:
        for index, path in enumerate(job.files):
            job.progress(index / len(job.files) if index else None, "Converting")
            work = tempfile.mkdtemp(prefix=".work-", dir=job.temp)
            try:
                out, remarks = convert_one(job, path, job.choice, work)
                final = free_path(job.temp, result_name(path, FORMATS[job.choice][1]))
                os.rename(out, final)
            finally:
                shutil.rmtree(work, ignore_errors=True)
            results.append(final)
            notes += remarks
        if job.cancelled.is_set():
            raise Cancelled
        done = True
    finally:
        if not done:
            for path in results:
                os.unlink(path)
    return results, " ".join(dict.fromkeys(notes))


# --- Messages ---


def work_on(jobs):
    while True:
        job = jobs.get()
        if job is None:
            return
        with job.lock:
            job.started = True
        if job.cancelled.is_set():
            job.end(type="error", text="Cancelled")
            continue
        try:
            files, note = convert(job)
            job.end(type="result", files=files, text=note)
        except Cancelled:
            job.end(type="error", text="Cancelled")
        except Problem as problem:
            job.end(type="error", text=problem.text, detail=problem.detail)
        except Exception as error:  # One bad image must not end the program.
            job.end(type="error", text="The conversion failed.", detail=f"{type(error).__name__}: {error}")


def main():
    # Everything that needs to be in time goes first.
    os.nice(10)
    waiting = queue.Queue()
    worker = threading.Thread(target=work_on, args=(waiting,), daemon=True)
    worker.start()
    jobs = {}
    temp = None
    for line in sys.stdin.buffer:
        try:
            message = json.loads(line)
            kind = message.get("type")
        except (ValueError, AttributeError):
            continue
        if kind == "start":
            temp = message["temp"]
            say(type="ready")
        elif kind == "menu":
            jobs = {i: job for i, job in jobs.items() if not job.ended}
            job = Job(message, temp)
            if jobs:
                job.progress(None, "Waiting for another image")
            jobs[job.id] = job
            waiting.put(job)
        elif kind == "cancel" and message.get("job") in jobs:
            job = jobs[message["job"]]
            job.cancelled.set()
            with job.lock:
                started = job.started
            if not started:
                job.end(type="error", text="Cancelled")
        elif kind == "stop":
            break
    for job in jobs.values():
        job.cancelled.set()
    waiting.put(None)
    worker.join(1.5)


if __name__ == "__main__":
    main()
