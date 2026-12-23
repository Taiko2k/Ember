"""Tests for the converter, with clips made by ffmpeg. Run from anywhere:

    python3 -m unittest discover -s scaffolds/discord-video/tests
"""

import importlib.util
import json
import os
import queue
import subprocess
import sys
import tempfile
import threading
import time
import unittest

MAIN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "main.py")
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("discord_video", MAIN)
converter = importlib.util.module_from_spec(spec)
spec.loader.exec_module(converter)


def ffmpeg(*arguments):
    subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-y", *arguments], check=True)


def probe(path):
    text = subprocess.run(["ffprobe", "-v", "error", "-of", "json", "-show_format", "-show_streams", "file:" + path],
                          check=True, capture_output=True, text=True).stdout
    return json.loads(text)


def children(pid):
    found = []
    for task in os.listdir(f"/proc/{pid}/task"):
        with open(f"/proc/{pid}/task/{task}/children") as f:
            found += f.read().split()
    return found


class Scaffold:
    """The program, as Underworld runs it."""

    def __init__(self, temp, code=None):
        command = [sys.executable, "-B", MAIN] if code is None else [sys.executable, "-B", "-c", code, MAIN]
        self.process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.messages = queue.Queue()
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()
        self.say(type="start", protocol=1, temp=temp, data=temp, settings={})
        assert self.next(5) == {"type": "ready"}

    def read(self):
        for line in self.process.stdout:
            self.messages.put(json.loads(line))

    def say(self, **message):
        self.process.stdin.write(json.dumps(message) + "\n")
        self.process.stdin.flush()

    def next(self, limit=60):
        return self.messages.get(timeout=limit)

    def end_of(self, job):
        """The last message about a job, and the progress before it."""
        progress = []
        while True:
            message = self.next()
            if message.get("job") != job:
                continue
            if message["type"] != "progress":
                return message, progress
            progress.append(message["fraction"])

    def close(self):
        self.say(type="stop")
        self.process.wait(3)
        self.reader.join(3)
        self.process.stdin.close()
        self.process.stdout.close()


class ConvertTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.folder = tempfile.TemporaryDirectory()
        cls.clips = os.path.join(cls.folder.name, "clips")
        os.mkdir(cls.clips)
        cls.count = 0

    @classmethod
    def tearDownClass(cls):
        cls.folder.cleanup()

    def setUp(self):
        self.temp = tempfile.mkdtemp(dir=self.folder.name)
        self.scaffold = None

    def tearDown(self):
        if self.scaffold:
            self.scaffold.close()

    def clip(self, name, *arguments):
        path = os.path.join(self.clips, name)
        ffmpeg(*arguments, "file:" + path)
        return path

    def convert(self, path, choice="discord", code=None):
        if not self.scaffold:
            self.scaffold = Scaffold(self.temp, code)
        ConvertTest.count += 1
        job = f"job-{self.count}"
        folder = os.path.join(self.temp, job)
        os.mkdir(folder)
        before = self.contents(path)
        self.scaffold.say(type="menu", job=job, item="convert", choice=choice, files=[path], temp=folder)
        end, progress = self.scaffold.end_of(job)
        self.assertEqual(self.contents(path), before, "the original was changed")
        return end, progress, folder

    def contents(self, path):
        if not os.path.isfile(path):
            return None
        with open(path, "rb") as f:
            return f.read()

    def good(self, path, size, duration, choice="discord", sound=True, code=None):
        end, progress, folder = self.convert(path, choice, code)
        self.assertEqual(end["type"], "result", end)
        (result,) = end["files"]
        self.assertEqual(os.listdir(folder), [os.path.basename(result)], "something was left behind")
        found = probe(result)
        streams = {s["codec_type"]: s for s in found["streams"]}
        picture = streams["video"]
        self.assertEqual((picture["codec_name"], picture["pix_fmt"]), ("h264", "yuv420p"))
        self.assertEqual((picture["width"], picture["height"]), size)
        self.assertEqual(picture.get("sample_aspect_ratio", "1:1"), "1:1")
        self.assertEqual("audio" in streams, sound)
        if sound:
            self.assertEqual(streams["audio"]["codec_name"], "aac")
        self.assertAlmostEqual(float(found["format"]["duration"]), duration, delta=0.25)
        self.assertLessEqual(os.path.getsize(result), converter.PRESETS[choice][0])
        data = self.contents(result)
        self.assertLess(data.index(b"moov"), data.index(b"mdat"), "can't start before it is loaded")
        # Playable to the end.
        errors = subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-i", "file:" + result, "-f", "null", "-"],
                                capture_output=True).stderr
        self.assertEqual(errors, b"")
        known = [p for p in progress if p is not None]
        self.assertEqual(known, sorted(known))
        return result, picture, end

    def test_ordinary(self):
        path = self.clip("a.mkv", "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30:d=3", "-f", "lavfi", "-i", "sine=d=3",
                         "-metadata", "location=+12.3+45.6/", "-metadata", "title=secret", "-c:v", "libx264",
                         "-preset", "ultrafast")
        result, picture, _ = self.good(path, (1280, 720), 3)
        self.assertEqual(os.path.basename(result), "a-discord.mp4")
        self.assertEqual(picture["r_frame_rate"], "30/1")
        self.assertNotIn(b"secret", self.contents(result))

    def test_limit_with_noise(self):
        # Noise can't be compressed, so this needs both passes. A made-up small limit keeps the test short.
        path = self.clip("noise.mkv", "-f", "lavfi", "-i", "color=gray:s=640x360:r=30:d=8,noise=alls=80:allf=t",
                         "-f", "lavfi", "-i", "anoisesrc=d=8", "-c:v", "libx264", "-preset", "ultrafast", "-qp", "10")
        limit = 700_000
        self.assertGreater(os.path.getsize(path), limit * 5)
        code = ("import runpy, sys; g = runpy.run_path(sys.argv[1]);"
                f"g['PRESETS']['small'] = ({limit}, 'x'); g['main']()")
        original = converter.PRESETS["small"]
        converter.PRESETS["small"] = (limit, "x")
        try:
            result, _, _ = self.good(path, (640, 360), 8, "small", code=code)
        finally:
            converter.PRESETS["small"] = original
        self.assertGreater(os.path.getsize(result), limit * 0.7, "much smaller than it could be")

    def test_rotated_odd_size_without_sound(self):
        flat = self.clip("flat.mp4", "-f", "lavfi", "-i", "testsrc2=s=322x180:r=25:d=1", "-pix_fmt", "yuv420p")
        path = self.clip("turned.mp4", "-display_rotation", "90", "-i", flat, "-c", "copy")
        self.good(path, (180, 322), 1, sound=False)
        path = self.clip("odd.mkv", "-f", "lavfi", "-i", "testsrc2=s=321x181:r=25:d=1", "-c:v", "ffv1")
        self.good(path, (320, 180), 1, sound=False)

    def test_odd_names(self):
        plain = self.clip("p.mp4", "-f", "lavfi", "-i", "testsrc2=s=160x120:r=10:d=0.5", "-pix_fmt", "yuv420p")
        for name in ["-i %03d [x]'\"$(y).mp4", "http:x\n.mp4", "ü 日本 🎬" * 9 + ".mp4", ".mp4"]:
            path = os.path.join(self.clips, name)
            os.link(plain, path)
            self.good(path, (160, 120), 0.5, sound=False)

    def test_hdr(self):
        path = self.clip("hdr.mkv", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=25:d=1", "-vf",
                         "format=yuv420p10le,setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc",
                         "-c:v", "libx265", "-x265-params", "log-level=error")
        self.assertEqual(probe(path)["streams"][0]["color_transfer"], "smpte2084")
        _, picture, _ = self.good(path, (640, 360), 1, sound=False)
        self.assertEqual(picture["color_transfer"], "bt709")

    def test_several_sound_tracks_and_a_variable_rate(self):
        path = self.clip("tracks.mkv", "-f", "lavfi", "-i", "testsrc2=s=320x240:r=30:d=2", "-f", "lavfi", "-i",
                         "sine=d=2", "-f", "lavfi", "-i", "anoisesrc=d=2", "-map", "0", "-map", "1", "-map", "2",
                         "-vf", "select='lt(t,1)+not(mod(n,5))'", "-fps_mode", "vfr")
        result, picture, end = self.good(path, (320, 240), 2)
        self.assertEqual(sum(s["codec_type"] == "audio" for s in probe(result)["streams"]), 1)
        self.assertIn("2 sound tracks", end["text"])
        self.assertEqual(picture["r_frame_rate"], picture["avg_frame_rate"])

    def test_very_short_tiny_and_without_a_length(self):
        path = self.clip("one.mkv", "-f", "lavfi", "-i", "testsrc2=s=32x18:r=25", "-frames:v", "1", "-c:v", "ffv1")
        self.good(path, (114, 64), 0.04, sound=False)
        path = self.clip("live.webm", "-f", "lavfi", "-i", "testsrc2=s=320x240:r=30:d=1", "-c:v", "libvpx",
                         "-deadline", "realtime", "-live", "1")
        self.assertNotIn("duration", probe(path)["format"])
        self.good(path, (320, 240), 1, sound=False)

    def test_what_cant_be_converted(self):
        broken = os.path.join(self.clips, "broken.mp4")
        with open(broken, "wb") as f:
            f.write(os.urandom(5000))
        sound = self.clip("sound.mp4", "-f", "lavfi", "-i", "sine=d=1")
        # Hours of one picture: quick to make, and too long for any preset.
        long = self.clip("long.mkv", "-f", "lavfi", "-i", "color=s=640x360:r=1:d=20000", "-c:v", "libx264",
                         "-preset", "ultrafast")
        for path, text in [(broken, "can't be read"), (sound, "no picture"), (long, "Too long for 20 MB"),
                           ("/not/there.mp4", "no longer there")]:
            end, _, folder = self.convert(path)
            self.assertEqual(end["type"], "error")
            self.assertIn(text, end["text"])
            self.assertEqual(os.listdir(folder), [])

    def test_cancel_and_stay_responsive(self):
        path = self.clip("big.mkv", "-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=60:d=20", "-c:v", "libx264",
                         "-preset", "ultrafast")
        self.scaffold = Scaffold(self.temp)
        folders = {}
        for job in ("first", "second"):
            folders[job] = os.path.join(self.temp, job)
            os.mkdir(folders[job])
            self.scaffold.say(type="menu", job=job, item="convert", choice="discord", files=[path], temp=folders[job])
        while not (self.scaffold.next().get("fraction") or 0) > 0:
            pass
        # The one that waits ends at once, although the other is being converted.
        start = time.monotonic()
        self.scaffold.say(type="cancel", job="second")
        self.assertEqual(self.scaffold.end_of("second")[0]["text"], "Cancelled")
        self.assertLess(time.monotonic() - start, 0.5)
        self.assertEqual(len(children(self.scaffold.process.pid)), 1)
        self.scaffold.say(type="cancel", job="first")
        self.assertEqual(self.scaffold.end_of("first")[0]["text"], "Cancelled")
        self.assertLess(time.monotonic() - start, 2.5)
        self.assertEqual(children(self.scaffold.process.pid), [])
        self.assertEqual([os.listdir(f) for f in folders.values()], [[], []])


class PlanTest(unittest.TestCase):
    def video(self, width, height, rate, duration, sound=True):
        video = converter.Video()
        video.width, video.height, video.duration = width, height, duration
        video.rate = converter.Fraction(rate)
        video.audio = 1 if sound else None
        return video

    def test_smaller_when_longer(self):
        sizes = []
        for duration in (5, 40, 90, 180, 400):
            chosen = converter.plan(self.video(1920, 1080, 60, duration), "discord")
            sizes.append((min(chosen.width, chosen.height), float(chosen.rate)))
        self.assertEqual(sizes, sorted(sizes, reverse=True))
        self.assertEqual(sizes[0], (1080, 60))
        self.assertLess(sizes[-1][0], 720)

    def test_too_long_names_a_preset_that_works(self):
        with self.assertRaises(converter.Problem) as raised:
            converter.plan(self.video(1920, 1080, 30, 900), "discord")
        self.assertIn("choose 50 MB", raised.exception.text)
        with self.assertRaises(converter.Problem) as raised:
            converter.plan(self.video(1920, 1080, 30, 9000), "nitro-basic")
        self.assertIn("Shorten it first", raised.exception.text)

    def test_extreme_shapes(self):
        for width, height in [(8, 4000), (10000, 100), (7680, 4320), (2, 2)]:
            chosen = converter.plan(self.video(width, height, 30, 5), "discord")
            self.assertEqual((chosen.width % 2, chosen.height % 2), (0, 0))
            self.assertLessEqual(max(chosen.width, chosen.height), converter.MAX_SIDE)

    def test_frame_rates(self):
        rate = converter.frame_rate
        self.assertEqual(rate(converter.Fraction(30000, 1001), 0), converter.Fraction(30000, 1001))
        self.assertEqual(rate(converter.Fraction(1000), converter.Fraction(29)), 30)
        self.assertEqual(rate(converter.Fraction(144), converter.Fraction(143)), 60)
        self.assertEqual(rate(converter.Fraction(0), converter.Fraction(0)), 30)


if __name__ == "__main__":
    unittest.main()
