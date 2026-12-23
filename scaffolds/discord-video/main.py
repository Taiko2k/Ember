"""Converts videos so that Discord takes them and plays them in the chat. See README.md for how it should behave.

Speaks Underworld's scaffold protocol: one JSON object per line on stdin and stdout. The main thread only reads
messages; a second one converts, one video after the other. Uses ffmpeg and ffprobe.
"""

import collections
import json
import math
import os
import queue
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from fractions import Fraction

# Largest file in bytes. Discord writes "MB" in its help and "MiB" in its developer documentation; counting in
# the smaller of the two is right for both. See README.md for the source.
PRESETS = {
    "discord": (20_000_000, "20 MB"),
    "nitro-basic": (50_000_000, "50 MB"),
    "small": (10_000_000, "10 MB"),
}
# The part of the limit to aim for; the encoder doesn't hit its target exactly.
MARGIN = 0.96
# Sizes to choose from, by the shorter side, with the bits per pixel each needs to look good.
SIZES = [(1080, 0.05), (720, 0.05), (540, 0.045), (480, 0.045), (360, 0.04)]
# Below this at the smallest size it is no longer decent, and refused.
LEAST_BITS = 0.035
# More bits per pixel than this can't be seen, so short videos don't fill the limit for nothing.
MOST_BITS = 0.12
# Discord's desktop app doesn't play videos with a side shorter than this.
MIN_SIDE = 64
MAX_SIDE = 3840
STANDARD_RATES = [24, 25, 30, 50, 60]
# ffmpeg is stopped when it gets no further for this long.
STALLED_AFTER = 120
MAX_TRIES = 4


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
        self.choice = message.get("choice") or "discord"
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


# --- Running programs ---


def run(job, command, folder=None, on_line=None):
    """Runs a program until it ends or the job is cancelled. Returns its exit code, output and last errors."""
    if job.cancelled.is_set():
        raise Cancelled
    process = subprocess.Popen(
        command, cwd=folder, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        encoding="utf-8", errors="replace",
    )
    last = time.monotonic()
    stalled = False
    errors = collections.deque(maxlen=30)

    def read_errors():
        for line in process.stderr:
            errors.append(line[:500].rstrip())

    def watch():
        nonlocal stalled
        while process.poll() is None:
            if job.cancelled.wait(1):
                break
            if time.monotonic() - last > STALLED_AFTER:
                stalled = True
                break
        else:
            return
        process.terminate()
        try:
            process.wait(0.7)
        except subprocess.TimeoutExpired:
            process.kill()

    reader = threading.Thread(target=read_errors, daemon=True)
    reader.start()
    threading.Thread(target=watch, daemon=True).start()
    lines = []
    for line in process.stdout:
        last = time.monotonic()
        if on_line:
            on_line(line)
        else:
            lines.append(line)
    code = process.wait()
    reader.join(2)
    process.stdout.close()
    process.stderr.close()
    if job.cancelled.is_set():
        raise Cancelled
    if stalled:
        raise Problem("The conversion got stuck.", "\n".join(errors))
    return code, "".join(lines), "\n".join(errors)


# --- Looking at a video ---


class Video:
    """What has to be known about a file to convert it."""

    def __init__(self):
        self.stream = 0
        self.audio = None
        self.audio_tracks = 0
        self.width = self.height = 0.0
        self.rate = Fraction(30)
        self.duration = 0.0
        self.interlaced = False
        self.transfer = ""
        self.matrix = ""
        self.rgb = False

    @property
    def hdr(self):
        return self.transfer in ("smpte2084", "arib-std-b67")


def number(value, default=0.0):
    try:
        value = float(value)
        return value if math.isfinite(value) else default
    except (TypeError, ValueError):
        return default


def fraction(value):
    try:
        return Fraction(value)
    except (TypeError, ValueError, ZeroDivisionError):
        return Fraction(0)


def source(path):
    # "file:" and the absolute path keep a name from being taken for an option or an address. A playlist can't
    # make ffmpeg open anything on the network either.
    return ["-protocol_whitelist", "file", "-i", "file:" + os.path.abspath(path)]


def probe(job, path):
    command = ["ffprobe", "-v", "error", "-of", "json", "-show_format", "-show_streams", *source(path)]
    code, text, errors = run(job, command)
    try:
        found = json.loads(text)
    except ValueError:
        found = {}
    streams = found.get("streams") or []
    if code != 0 or not streams:
        raise Problem("This video can't be read.", errors)
    return found, streams


def look_at(job, path):
    if not os.path.isfile(path):
        raise Problem("The video is no longer there.")
    found, streams = probe(job, path)

    def default(stream):
        return (stream.get("disposition") or {}).get("default") == 1

    # A cover picture is a video stream as well.
    videos = [s for s in streams if s.get("codec_type") == "video" and s.get("width")
              and not (s.get("disposition") or {}).get("attached_pic")]
    # Tracks of an unknown type have no sample rate, and can't be decoded.
    audios = [s for s in streams if s.get("codec_type") == "audio" and number(s.get("sample_rate")) > 0]
    if not videos:
        raise Problem("There is no picture in this file.")
    main = next(filter(default, videos), videos[0])
    video = Video()
    video.stream = main["index"]
    video.audio_tracks = len(audios)
    if audios:
        video.audio = next(filter(default, audios), audios[0])["index"]

    width, height = float(main["width"]), float(main["height"])
    pixel = fraction((main.get("sample_aspect_ratio") or "1:1").replace(":", "/"))
    if 0 < pixel < 100:
        width *= float(pixel)
    rotation = next((number(d["rotation"]) for d in main.get("side_data_list") or [] if "rotation" in d), 0)
    if round(rotation / 90) % 2:
        width, height = height, width
    video.width, video.height = width, height

    video.rate = frame_rate(fraction(main.get("r_frame_rate")), fraction(main.get("avg_frame_rate")))
    video.interlaced = main.get("field_order") in ("tt", "bb", "tb", "bt")
    video.transfer = main.get("color_transfer") or ""
    video.matrix = main.get("color_space") or ""
    pixels = main.get("pix_fmt") or ""
    video.rgb = pixels.startswith(("rgb", "bgr", "gbr", "argb", "abgr", "0rgb", "0bgr", "pal8", "x2rgb", "x2bgr"))
    video.duration = number((found.get("format") or {}).get("duration")) or number(main.get("duration"))
    if video.duration <= 0:
        # Recordings that were not finished properly don't say how long they are.
        video.duration = measure(job, path, video)
    video.duration = max(video.duration, float(1 / video.rate))
    return video


def frame_rate(nominal, average):
    """A constant rate for the result. The nominal one is the best guess, except where a variable rate makes it
    absurdly high."""
    if 1 <= nominal <= 61:
        return nominal
    if not average:
        return Fraction(30)
    if average > 45:
        return Fraction(60)
    return Fraction(next(rate for rate in STANDARD_RATES if rate >= max(average, 30)))


def measure(job, path, video):
    """Finds the length by reading the whole file."""
    end = 0.0

    def on_line(line):
        nonlocal end
        start, _, length = line.strip().strip(",").partition(",")
        end = max(end, number(start) + number(length.strip(",")))

    run(job, ["ffprobe", "-v", "error", "-select_streams", str(video.stream), "-show_entries",
              "packet=pts_time,duration_time", "-of", "csv=p=0", *source(path)], on_line=on_line)
    return end


# --- Deciding how to convert ---


class Plan:
    def __init__(self, width, height, rate, video_bits, audio_bits, plenty):
        self.width = width
        self.height = height
        self.rate = rate
        self.video_bits = video_bits
        self.audio_bits = audio_bits
        # There is room for more than can be seen, so quality decides and not size.
        self.plenty = plenty


def even(value):
    return max(2, round(value / 2) * 2)


def fit(video, short):
    """Size of the result with the shorter side at most `short`, never enlarged except to be playable."""
    small, large = sorted((video.width, video.height))
    scale = min(1, short / small, MAX_SIDE / large)
    if small * scale < MIN_SIDE and large * MIN_SIDE / small <= 1920:
        scale = MIN_SIDE / small
    return even(video.width * scale), even(video.height * scale)


def bits_for(video, limit):
    """Bits per second for everything, after what the MP4 file itself needs for each frame."""
    frames = video.duration * float(video.rate) * 16 + video.duration * 47 * 8
    return (limit * MARGIN - frames - 4096) * 8 / video.duration


def longest(video, limit):
    """Seconds that would still be decent, or None if this video is short enough."""
    width, height = fit(video, SIZES[-1][0])
    rate = min(float(video.rate), 30)
    least = max(width * height * max(rate, 15) * LEAST_BITS, 60_000)
    if video.audio is not None:
        least += 48_000
    if bits_for(video, limit) >= least:
        return None
    return limit * MARGIN * 8 / (least + float(video.rate) * 128 + 3000)


def plan(video, choice):
    limit, name = PRESETS[choice]
    most = longest(video, limit)
    if most is not None:
        larger = [p for p in PRESETS.values() if p[0] > limit and longest(video, p[0]) is None]
        advice = f"Shorten it, or choose {min(larger)[1]}." if larger else "Shorten it first."
        raise Problem(f"Too long for {name}: about {spoken_time(most)} is the most that still looks decent. {advice}")
    total = bits_for(video, limit)
    audio = 0
    if video.audio is not None:
        steps = [(1_200_000, 128_000), (600_000, 96_000), (300_000, 64_000)]
        audio = next((bits for least, bits in steps if total >= least), 48_000)
    bits = total - audio
    # The largest size that looks good; at each size, a lower frame rate before a smaller picture.
    slower = video.rate if video.rate <= 30 else video.rate / 2
    options = [(short, need, rate) for short, need in SIZES for rate in dict.fromkeys((video.rate, slower))]
    for short, need, rate in options:
        width, height = fit(video, short)
        # Few frames don't make each of them cheaper.
        per_second = width * height * max(float(rate), 15)
        if bits >= per_second * need:
            break
    most = per_second * MOST_BITS
    return Plan(width, height, rate, int(min(bits, 50_000_000)), audio, bits > most)


def spoken_time(seconds):
    if seconds < 90:
        return f"{max(1, int(seconds))} seconds"
    return f"{int(seconds / 60)} minutes"


# --- Converting ---


def picture_filters(video, plan, can_tone_map):
    filters = []
    if video.interlaced:
        filters.append("bwdif=mode=send_frame:deint=interlaced")
    size = f"scale={plan.width}:{plan.height}:flags=lanczos"
    if video.hdr:
        filters.append(size)
        if can_tone_map:
            # Bright HDR colours are brought into the normal range instead of being cut off. What is not in the
            # file about its colours is filled in with what HDR video uses.
            filters += [
                f"zscale=tin={video.transfer}:pin=bt2020:min=bt2020nc:rin=tv:t=linear:p=bt709:npl=100",
                "format=gbrpf32le", "tonemap=hable:desat=0", "zscale=t=bt709:p=bt709:m=bt709:r=tv",
            ]
    else:
        # Everything becomes BT.709, which is what players assume. A video that doesn't say what it has is
        # taken for BT.709 if it is HD and BT.601 otherwise, like players do.
        size += ":out_color_matrix=bt709:out_range=tv"
        if not video.rgb:
            known = {"bt709": "bt709", "smpte170m": "bt601", "bt470bg": "bt601", "bt2020nc": "bt2020"}
            guess = "bt709" if min(video.width, video.height) >= 720 else "bt601"
            size += f":in_color_matrix={known.get(video.matrix, guess)}"
        filters.append(size)
    if min(plan.width, plan.height) < MIN_SIDE:
        filters.append(f"pad=max(iw\\,{MIN_SIDE}):max(ih\\,{MIN_SIDE}):(ow-iw)/2:(oh-ih)/2")
    return ",".join([*filters, "setsar=1", "format=yuv420p"])


def encode(job, path, video, plan, folder, limit, report):
    """Makes `out.mp4` in `folder`, below the limit."""
    _, filters, _ = run(job, ["ffmpeg", "-hide_banner", "-filters"])
    can_tone_map = " zscale " in filters and " tonemap " in filters
    start = ["ffmpeg", "-hide_banner", "-nostdin", "-nostats", "-loglevel", "error", "-progress", "pipe:1",
             "-stats_period", "0.25", "-y", *source(path)]
    picture = ["-map", f"0:{video.stream}", "-vf", picture_filters(video, plan, can_tone_map),
               "-r", str(plan.rate), "-fps_mode", "cfr", "-c:v", "libx264", "-preset", "medium",
               "-profile:v", "high", "-g", str(max(1, round(plan.rate * 5))),
               "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv"]
    sound = ["-an"]
    if video.audio is not None:
        sound = ["-map", f"0:{video.audio}", "-c:a", "aac", "-b:a", str(plan.audio_bits), "-ac", "2", "-ar", "48000",
                 "-af", "aresample=async=1:first_pts=0"]
    # Titles are left out too: phones write the place where a video was taken into it.
    end = ["-sn", "-dn", "-map_metadata", "-1", "-map_chapters", "-1", "-movflags", "+faststart", "-f", "mp4", "out.mp4"]
    out = os.path.join(folder, "out.mp4")

    def ffmpeg(arguments, begin, share):
        def on_line(line):
            key, _, value = line.strip().partition("=")
            if key == "out_time_us":
                done = min(1, max(0, number(value) / 1e6 / video.duration))
                report(begin + share * done)

        code, _, errors = run(job, start + arguments, folder, on_line)
        if code != 0:
            if "No space left" in errors:
                raise Problem("There is not enough space on the disk.", errors)
            raise Problem("This video can't be converted.", errors)

    if plan.plenty:
        rate = plan.video_bits
        ffmpeg([*picture, "-crf", "20", "-maxrate", str(rate), "-bufsize", str(rate), *sound, *end], 0, 1)
        if os.path.getsize(out) <= limit:
            return out
    rate = plan.video_bits
    for attempt in range(MAX_TRIES):
        target = ["-b:v", str(rate), "-maxrate", str(rate * 3 // 2), "-bufsize", str(rate * 2), "-passlogfile", "pass"]
        if attempt == 0:
            ffmpeg([*picture, *target, "-pass", "1", "-an", "-sn", "-dn", "-f", "null", "-"], 0, 0.3)
        ffmpeg([*picture, *target, "-pass", "2", *sound, *end], 0.3, 0.7)
        size = os.path.getsize(out)
        if size <= limit:
            return out
        rate = max(1000, int(rate * min(0.95, limit * MARGIN / size * 0.97)))
    raise Problem("The video couldn't be made small enough.", f"The last try had {size} bytes, the limit is {limit}.")


def check(job, out, video):
    """Makes sure that the result is what it should be, and complete."""
    found, streams = probe(job, out)
    picture = next((s for s in streams if s.get("codec_type") == "video"), {})
    if picture.get("codec_name") != "h264" or picture.get("pix_fmt") != "yuv420p":
        raise Problem("The conversion went wrong.", "The result is not H.264 with yuv420p.")
    length = number(found["format"].get("duration"))
    if length < video.duration * 0.9 - 1:
        raise Problem(f"The video is damaged: only the first {spoken_time(length)} can be read.")


def result_name(path):
    stem = os.path.splitext(os.path.basename(path))[0]
    stem = "".join(c for c in stem if c.isprintable()).strip(" .") or "video"
    # File systems count bytes, not letters.
    return stem.encode("utf-8", "ignore")[:180].decode("utf-8", "ignore") + "-discord.mp4"


def free_path(folder, name):
    stem, extension = os.path.splitext(name)
    path, count = os.path.join(folder, name), 2
    while os.path.lexists(path):
        path, count = os.path.join(folder, f"{stem} {count}{extension}"), count + 1
    return path


def convert(job):
    if job.choice not in PRESETS:
        raise Problem("This preset doesn't exist.")
    if not job.files:
        raise Problem("There is no video to convert.")
    limit, _ = PRESETS[job.choice]
    results, notes = [], []
    work = tempfile.mkdtemp(prefix=".work-", dir=job.temp)
    done = False
    try:
        for index, path in enumerate(job.files):
            job.progress(None, "Reading the video")
            video = look_at(job, path)
            chosen = plan(video, job.choice)
            furthest = 0

            def report(part, index=index):
                # A second try starts over; what is shown doesn't.
                nonlocal furthest
                furthest = max(furthest, part)
                job.progress((index + furthest) / len(job.files), "Converting")

            out = encode(job, path, video, chosen, work, limit, report)
            check(job, out, video)
            if video.audio_tracks > 1:
                notes.append(f"Only the main one of {video.audio_tracks} sound tracks was kept.")
            final = free_path(job.temp, result_name(path))
            os.rename(out, final)
            results.append(final)
        if job.cancelled.is_set():
            raise Cancelled
        done = True
    finally:
        shutil.rmtree(work, ignore_errors=True)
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
        except Exception as error:  # One bad video must not end the program.
            job.end(type="error", text="The conversion failed.", detail=f"{type(error).__name__}: {error}")


def main():
    # Converting takes all processors it can get; everything that needs to be in time goes first.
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
                job.progress(None, "Waiting for another video")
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
