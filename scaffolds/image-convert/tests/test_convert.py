"""Tests for the converter, with images made by ImageMagick. Run from anywhere:

    python3 -m unittest discover -s scaffolds/image-convert/tests

The ones for JPEG XL are skipped without cjxl and djxl.
"""

import importlib.util
import json
import os
import queue
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import zlib

MAIN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "main.py")
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("image_convert", MAIN)
converter = importlib.util.module_from_spec(spec)
spec.loader.exec_module(converter)

needs_jxl = unittest.skipUnless(shutil.which("cjxl") and shutil.which("djxl"), "cjxl and djxl are not installed")


def magick(*arguments):
    return subprocess.run(["magick", *arguments], check=True, capture_output=True, text=True).stdout


def exif(orientation, thumbnail=b"\xff\xd8THUMBNAIL\xff\xd9"):
    """EXIF data with an orientation, a camera's name and a thumbnail."""
    make = b"UnderworldCam\0"
    first = 8
    strings = first + 2 + 2 * 12 + 4
    second = strings + len(make) + 1
    data = struct.pack(">2sHI", b"MM", 42, first)
    data += struct.pack(">H", 2) + struct.pack(">HHII", 0x010F, 2, len(make), strings)
    data += struct.pack(">HHIHH", 0x0112, 3, 1, orientation, 0) + struct.pack(">I", second) + make + b"\0"
    start = second + 2 + 2 * 12 + 4
    data += struct.pack(">H", 2) + struct.pack(">HHII", 0x0201, 4, 1, start)
    data += struct.pack(">HHII", 0x0202, 4, 1, len(thumbnail)) + struct.pack(">I", 0) + thumbnail
    return b"Exif\0\0" + data


def segment(kind, body):
    return b"\xff" + kind + struct.pack(">H", len(body) + 2) + body


class ConvertTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.folder = tempfile.TemporaryDirectory()
        cls.images = os.path.join(cls.folder.name, "images")
        os.mkdir(cls.images)
        cls.count = 0

    @classmethod
    def tearDownClass(cls):
        cls.folder.cleanup()

    def setUp(self):
        self.temp = tempfile.mkdtemp(dir=self.folder.name)
        self.start()

    def start(self, **environment):
        self.process = subprocess.Popen([sys.executable, "-B", MAIN], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        text=True, env={**os.environ, **environment})
        self.messages = messages = queue.Queue()
        output = self.process.stdout
        self.reader = threading.Thread(target=lambda: [messages.put(json.loads(line)) for line in output], daemon=True)
        self.reader.start()
        self.say(type="start", protocol=1, temp=self.temp, data=self.temp, settings={})
        self.assertEqual(self.messages.get(timeout=5), {"type": "ready"})

    def tearDown(self):
        self.say(type="stop")
        self.process.wait(3)
        self.reader.join(3)
        self.process.stdin.close()
        self.process.stdout.close()

    def say(self, **message):
        self.process.stdin.write(json.dumps(message) + "\n")
        self.process.stdin.flush()

    def path(self, name):
        return os.path.join(self.images, name)

    def make(self, name, *arguments):
        magick(*arguments, self.path(name))
        return self.path(name)

    def write(self, name, data):
        with open(self.path(name), "wb") as f:
            f.write(data)
        return self.path(name)

    def begin(self, path, choice):
        ConvertTest.count += 1
        job = f"job-{self.count}"
        folder = os.path.join(self.temp, job)
        os.mkdir(folder)
        self.say(type="menu", job=job, item="convert", choice=choice, files=[path], temp=folder)
        return job, folder

    def end_of(self, job):
        while True:
            message = self.messages.get(timeout=60)
            if message["job"] == job and message["type"] != "progress":
                return message

    def contents(self, path):
        with open(path, "rb") as f:
            return f.read()

    def convert(self, path, choice):
        before = self.contents(path)
        job, folder = self.begin(path, choice)
        end = self.end_of(job)
        self.assertEqual(self.contents(path), before, "the original was changed")
        self.assertEqual(end["type"], "result", end)
        (result,) = end["files"]
        self.assertEqual(os.listdir(folder), [os.path.basename(result)], "something was left behind")
        return result, end["text"]

    def refused(self, path, choice, text):
        job, folder = self.begin(path, choice)
        end = self.end_of(job)
        self.assertEqual(end["type"], "error", end)
        self.assertIn(text, end["text"])
        self.assertEqual(os.listdir(folder), [])

    def difference(self, a, b):
        """Largest difference of any pixel, from 0 to 1."""
        text = subprocess.run(["magick", "compare", "-metric", "PAE", a, b, "null:"], capture_output=True, text=True).stderr
        return float(text.split("(")[1].split(")")[0])

    def viewable(self, path):
        """The image as a PNG, also for JPEG XL."""
        if not path.endswith(".jxl"):
            return path
        out = path + ".png"
        subprocess.run(["djxl", path, out, "--quiet"], check=True)
        return out

    def test_16_bit_with_transparency_to_png(self):
        path = self.make("deep.tiff", "-size", "80x60", "gradient:rgba(255,0,0,0.2)-rgba(0,0,255,0.9)", "-depth", "16")
        result, text = self.convert(path, "png")
        self.assertEqual((os.path.basename(result), text), ("deep.png", ""))
        self.assertEqual(self.difference(path, result), 0)
        # Bit depth 16, colour type 6: red, green, blue and transparency.
        self.assertEqual(self.contents(result)[24:26], b"\x10\x06")

    def test_transparency_becomes_white_in_jpeg(self):
        path = self.make("clear.png", "-size", "64x64", "xc:none", "-fill", "#0000ff", "-draw", "rectangle 32,0 63,63")
        result, _ = self.convert(path, "jpeg")
        self.assertEqual(os.path.basename(result), "clear.jpg")
        info = magick(result, "-format", "%m %Q %[jpeg:sampling-factor] %[fx:p{5,5}.r+p{5,5}.g+p{5,5}.b>2.97]", "info:")
        self.assertEqual(info, "JPEG 92 1x1,1x1,1x1 1")

    @needs_jxl
    def test_jpeg_to_jxl_and_back_is_the_same_file(self):
        path = self.make("photo.jpg", "-size", "300x200", "plasma:red-blue", "-quality", "80")
        with open(path, "ab") as f:
            f.write(b"something after the end")
        packed, text = self.convert(path, "jxl")
        self.assertEqual(text, "")
        self.assertLess(os.path.getsize(packed), os.path.getsize(path))
        back, _ = self.convert(packed, "jpeg")
        self.assertEqual(self.contents(back), self.contents(path))

    @needs_jxl
    def test_png_to_jxl_and_back(self):
        path = self.make("p.png", "-size", "200x100", "gradient:rgba(255,0,0,0.5)-rgba(0,90,255,1)", "-depth", "16")
        packed, _ = self.convert(path, "jxl")
        back, _ = self.convert(packed, "png")
        self.assertLess(self.difference(path, back), 0.1)
        self.assertEqual(self.contents(back)[25], 6, "the transparency is gone")
        self.assertTrue(self.convert(packed, "jpeg")[0].endswith("p.jpg"))

    def test_rotation_metadata_and_profile(self):
        # Lies on its side: the red half is to the left, and on top when it is turned.
        plain = self.contents(self.make("plain.jpg", "-size", "40x40", "xc:red", "xc:blue", "+append"))
        xmp = b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta xmlns:x='adobe:ns:meta/'>UnderworldNote</x:xmpmeta>"
        # Any profile will do; this one is made here, so that none has to be installed.
        profile = srgb_profile()
        path = self.write("turned.jpg", plain[:2] + segment(b"\xe1", exif(6)) + segment(b"\xe1", xmp)
                          + segment(b"\xe2", b"ICC_PROFILE\0\1\1" + profile) + plain[2:])
        look = ("-auto-orient", "-format", "%w %h %[fx:p{20,10}.r>0.8] %[fx:p{20,70}.b>0.8]", "info:")
        result, _ = self.convert(path, "png")
        self.assertEqual(magick(result, *look), "40 80 1 1")
        self.assertEqual(magick(result, "-format", "%[EXIF:Orientation] %[EXIF:Make]", "info:"), "1 UnderworldCam")
        self.assertNotIn(b"THUMBNAIL", self.contents(result))
        self.assertIn("UnderworldNote", magick(result, "XMP:-"))
        jpeg, _ = self.convert(self.make("turned.png", path), "jpeg")
        self.assertEqual(magick(jpeg, *look), "40 80 1 1")
        self.assertEqual(magick(jpeg, "-format", "%[EXIF:Orientation] %[EXIF:Make]", "info:"), "1 UnderworldCam")
        self.assertNotIn(b"THUMBNAIL", self.contents(jpeg))
        kept = self.path("kept.icc")
        magick(result, kept)
        self.assertEqual(self.contents(kept), profile)
        if shutil.which("cjxl") and shutil.which("djxl"):
            # JPEG XL turns the picture itself and still has the old orientation in its EXIF data.
            packed, _ = self.convert(path, "jxl")
            self.assertEqual(magick(self.viewable(packed), "-format", "%w %h", "info:"), "40 80")
            os.unlink(packed + ".png")
            self.assertEqual(magick(self.convert(packed, "png")[0], *look), "40 80 1 1")
            # From pixels, with the EXIF data on the way.
            packed, _ = self.convert(self.path("turned.png"), "jxl")
            self.assertEqual(magick(self.convert(packed, "png")[0], *look), "40 80 1 1")

    def test_avif_is_not_turned_twice(self):
        with open(self.path("h.exif"), "wb") as f:
            f.write(exif(6))
        try:
            path = self.make("h.avif", "-size", "80x40", "xc:red", "-profile", self.path("h.exif"))
        except subprocess.CalledProcessError:
            self.skipTest("ImageMagick can't write AVIF")
        shown = magick("AVIF:" + path, "-format", "%w %h", "info:")
        result, _ = self.convert(path, "png")
        self.assertEqual(magick(result, "-auto-orient", "-format", "%w %h", "info:"), shown)

    def test_animations_and_pages(self):
        frames = ["-size", "50x50", "xc:red", "xc:lime", "xc:blue"]
        for name, text in [("a.gif", "first of 3 frames"), ("a.webp", "first of 3 frames"), ("a.tiff", "first of 3 pages")]:
            result, note = self.convert(self.make(name, *frames), "png")
            self.assertIn(text, note)
            self.assertEqual(magick(result, "-format", "%w %[fx:p{5,5}.r>0.9] %[fx:p{5,5}.g<0.1]|", "info:"), "50 1 1|")

    def test_animated_png(self):
        # An ordinary PNG with the chunk that says it has frames.
        data = self.contents(self.make("still.png", "-size", "20x20", "xc:red"))
        chunk = b"acTL" + struct.pack(">II", 7, 0)
        chunk = struct.pack(">I", 8) + chunk + struct.pack(">I", zlib.crc32(chunk))
        path = self.write("moving.png", data[:33] + chunk + data[33:])
        self.assertIn("first of 7 frames", self.convert(path, "jpeg")[1])

    def test_odd_names(self):
        plain = self.make("n.png", "-size", "10x10", "xc:red")
        names = ["msl:x.png", "a[0].png", "-write x.png", "%d *?~{a,b}.png", "a\n'\"$(x).png", "@list.png",
                 "ü 日本 🎬" * 10 + ".png", ".png", "none"]
        for name in names:
            os.link(plain, self.path(name))
            result, _ = self.convert(self.path(name), "jpeg")
            self.assertTrue(result.endswith(".jpg"))
        self.assertEqual(os.path.basename(self.convert(self.path("a[0].png"), "jpeg")[0]), "a[0].jpg")

    def test_what_cant_be_converted(self):
        good = self.make("g.png", "-size", "200x200", "plasma:")
        whole = self.contents(self.make("w.jpg", "-size", "200x200", "plasma:"))
        data = self.contents(good)
        # Says that it has 60000 x 60000 pixels.
        head = b"IHDR" + struct.pack(">II", 60000, 60000) + data[24:29]
        bomb = data[:12] + head + struct.pack(">I", zlib.crc32(head)) + data[33:]
        script = b"<?xml version='1.0'?><image><read filename='/etc/passwd'/></image>"
        self.refused(self.write("cut.jpg", whole[:len(whole) // 2]), "png", "damaged")
        self.refused(self.write("cut.png", data[:5000]), "jpeg", "damaged")
        self.refused(self.write("script.png", script), "jpeg", "can't be converted")
        self.refused("/not/there.png", "jpeg", "no longer there")
        self.refused(good, "png", "already is a PNG")
        self.refused(self.write("bomb.png", bomb), "jpeg", "too large")

    def test_without_jxl_tools(self):
        path = self.make("t.png", "-size", "10x10", "xc:red")
        tools = os.path.join(self.temp, "bin")
        os.mkdir(tools)
        os.symlink(shutil.which("magick"), os.path.join(tools, "magick"))
        self.tearDown()
        self.start(PATH=tools)
        self.refused(path, "jxl", "JPEG XL needs cjxl, which is not installed")
        self.convert(path, "jpeg")

    def test_large_and_cancel(self):
        path = self.make("large.png", "-size", "9000x6000", "gradient:red-blue", "-define", "png:compression-level=1")
        job, folder = self.begin(path, "jpeg")
        waiting, other = self.begin(path, "jpeg")
        time.sleep(0.4)
        start = time.monotonic()
        self.say(type="cancel", job=waiting)
        self.assertEqual(self.end_of(waiting)["text"], "Cancelled")
        self.say(type="cancel", job=job)
        self.assertEqual(self.end_of(job)["text"], "Cancelled")
        self.assertLess(time.monotonic() - start, 1)
        self.assertEqual(os.listdir(folder) + os.listdir(other), [])
        result, _ = self.convert(path, "jpeg")
        self.assertEqual(magick("-ping", result, "-format", "%w %h", "info:"), "9000 6000")


def srgb_profile():
    """A minimal colour profile with sRGB's primaries and a gamma of 2.2."""
    fixed = lambda *values: b"".join(struct.pack(">i", round(v * 65536)) for v in values)
    xyz = lambda *values: b"XYZ \0\0\0\0" + fixed(*values)
    text = b"desc\0\0\0\0" + struct.pack(">I", 5) + b"Test\0" + bytes(78)
    curve = b"curv\0\0\0\0" + struct.pack(">IH", 1, round(2.2 * 256)) + b"\0\0"
    tags = {b"desc": text + bytes(-len(text) % 4), b"cprt": b"text\0\0\0\0None", b"wtpt": xyz(0.9642, 1, 0.8249),
            b"rXYZ": xyz(0.4361, 0.2225, 0.0139), b"gXYZ": xyz(0.3851, 0.7169, 0.0971),
            b"bXYZ": xyz(0.1431, 0.0606, 0.7141), b"rTRC": curve, b"gTRC": curve, b"bTRC": curve}
    table, body = struct.pack(">I", len(tags)), b""
    start = 128 + 4 + 12 * len(tags)
    for name, data in tags.items():
        table += struct.pack(">4sII", name, start + len(body), len(data))
        body += data
    head = struct.pack(">I4xI4s4s4s", start + len(body), 0x02100000, b"mntr", b"RGB ", b"XYZ ")
    head += struct.pack(">6H", 2026, 1, 1, 0, 0, 0) + b"acsp" + bytes(28) + fixed(0.9642, 1, 0.8249)
    return head + bytes(128 - len(head)) + table + body


if __name__ == "__main__":
    unittest.main()
