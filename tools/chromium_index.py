#!/usr/bin/env python3
"""Writes nui-cef/chromium.txt, the list the launcher checks its Chromium against (cli/src/chromium.rs).

    python3 tools/chromium_index.py <version> <Chromium zip> <chromium.txt>

Its lines, in this order:

    version=158.0.7
    asset=VI-MP-chromium-158.0.7-x64.zip
    size=<bytes of the zip>
    sha256=<of the zip>
    file=<sha256> <size> <offset> <packed size> <deflate|store> <path>

One `file` line for each file of the zip: SHA-256 and size of the file itself, and where its packed bytes are in the
zip, so that the launcher can ask a release's one zip for only the files it lacks (HTTP ranges).
"""
import hashlib
import os
import re
import struct
import sys
import zipfile

FOLDER = "nui-cef/"
METHODS = {zipfile.ZIP_STORED: "store", zipfile.ZIP_DEFLATED: "deflate"}


def index(zip_path):
    """The `file=` values of every file in the zip, in the zip's order."""
    lines = []
    with open(zip_path, "rb") as raw, zipfile.ZipFile(zip_path) as z:
        for info in sorted(z.infolist(), key=lambda i: i.header_offset):
            if info.is_dir():
                continue
            path = info.filename[len(FOLDER):]
            # What the launcher accepts (plain() in chromium.rs), so that a name it would refuse stops the release.
            if not info.filename.startswith(FOLDER) or not all(
                re.fullmatch(r"[A-Za-z0-9_+-](?:[A-Za-z0-9_+.-]*[A-Za-z0-9_+-])?", part) for part in path.split("/")
            ):
                raise ValueError(f"a path the launcher does not take: {info.filename}")
            if info.compress_type not in METHODS or info.flag_bits & 1:
                raise ValueError(f"packed in a way the launcher does not read: {info.filename}")
            # The local header's name and extra field may be longer than the directory's.
            raw.seek(info.header_offset)
            header = raw.read(30)
            if header[:4] != b"PK\x03\x04":
                raise ValueError(f"no local header: {info.filename}")
            name, extra = struct.unpack("<HH", header[26:30])
            with z.open(info) as f:
                digest = hashlib.file_digest(f, "sha256").hexdigest()
            offset = info.header_offset + 30 + name + extra
            lines.append(f"{digest} {info.file_size} {offset} {info.compress_size} {METHODS[info.compress_type]} {path}")
    if not lines:
        raise ValueError("the zip has no files")
    return lines


def main():
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    version, zip_path, out = sys.argv[1:]
    with open(zip_path, "rb") as f:
        whole = hashlib.file_digest(f, "sha256").hexdigest()
    lines = [f"version={version}", f"asset={os.path.basename(zip_path)}", f"size={os.path.getsize(zip_path)}", f"sha256={whole}"]
    lines += [f"file={line}" for line in index(zip_path)]
    with open(out, "w", encoding="ascii", newline="\r\n") as f:
        f.write("\n".join(lines) + "\n")


if __name__ == "__main__":
    main()
