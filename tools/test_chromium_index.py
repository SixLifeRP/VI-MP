#!/usr/bin/env python3
"""chromium_index.py: each file can be taken out of the zip with its line alone, as the launcher does."""
import hashlib
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest
import zipfile
import zlib

import chromium_index

FILES = {"nui-cef/libcef.dll": os.urandom(5000) * 9, "nui-cef/locales/en-US.pak": b"words " * 900, "nui-cef/empty.txt": b""}


class Index(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.zip = os.path.join(self.dir.name, "VI-MP-chromium-1.2.3-x64.zip")

    def tearDown(self):
        self.dir.cleanup()

    def pack(self, files, method=zipfile.ZIP_DEFLATED):
        with zipfile.ZipFile(self.zip, "w", method) as z:
            z.writestr("nui-cef/", b"")
            for name, data in files.items():
                info = zipfile.ZipInfo(name)
                info.compress_type = method
                info.extra = b"\x55\x54\x01\x00\x00"  # as tar.exe, which writes times there
                z.writestr(info, data)

    def test_every_line_is_enough_for_its_file(self):
        for method in chromium_index.METHODS:
            self.pack(FILES, method)
            raw = pathlib.Path(self.zip).read_bytes()
            got = {}
            for line in chromium_index.index(self.zip):
                digest, size, at, packed, how, path = line.split(" ")
                data = raw[int(at):int(at) + int(packed)]
                if how == "deflate":
                    data = zlib.decompress(data, -15)
                self.assertEqual((hashlib.sha256(data).hexdigest(), len(data)), (digest, int(size)))
                got["nui-cef/" + path] = data
            self.assertEqual(got, FILES)

    def test_the_list(self):
        self.pack(FILES)
        out = os.path.join(self.dir.name, "chromium.txt")
        subprocess.run([sys.executable, chromium_index.__file__, "1.2.3", self.zip, out], check=True)
        lines = pathlib.Path(out).read_text(encoding="ascii").splitlines()
        self.assertEqual(lines[:3], ["version=1.2.3", "asset=VI-MP-chromium-1.2.3-x64.zip", f"size={os.path.getsize(self.zip)}"])
        self.assertEqual(len(lines), 4 + len(FILES))

    def test_a_path_the_launcher_refuses_stops_it(self):
        for name in "other/a.dll", "nui-cef/../a.dll", "nui-cef/a b.dll", "nui-cef/.a":
            self.pack({name: b"x"})
            with self.assertRaises(ValueError, msg=name):
                chromium_index.index(self.zip)


if __name__ == "__main__":
    unittest.main()
