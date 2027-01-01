"""Assemble a staged Windows payload or ZIP from a locked native build and tracked RPC sources."""

import base64
import csv
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
from urllib.request import urlretrieve
from zipfile import ZIP_DEFLATED, ZipFile


ROOT = Path(__file__).resolve().parents[2]
PYTHON = "3.13.2"
EMBED_SHA256 = "1e803610b140cbf69dfa2ceaaeb39651bef75a239c381289e827c30862a27b93"
FORK_INFO = "python/fork/ytmusicapi-1.11.5.dist-info"


def stage(executable: Path, output: Path) -> None:
    if sys.platform != "win32" or sys.version_info[:2] != (3, 13) or sys.maxsize <= 2**32:
        raise RuntimeError("Install dependencies using 64-bit Windows Python 3.13")
    if output.is_symlink() or output.is_junction():
        raise RuntimeError("Staging directory must not be a link")
    if output.exists() and (not output.is_dir() or any(output.iterdir())):
        raise RuntimeError("Staging directory must be empty")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=f".{output.name}.", dir=output.parent) as tmp:
        work = Path(tmp)
        staged = work / "payload"
        pybin = staged / "python/bin"
        tools = staged / "tools"
        tools.mkdir(parents=True)
        shutil.copyfile(executable, staged / "goymusic-native.exe")

        # Never copy a working directory (including python/ or the rest of fork/).
        src = work / "tracked.zip"
        lock = "native/packaging/requirements-win-amd64-py313.lock"
        subprocess.run([
            "git", "archive", "-o", src, "HEAD", "python/api.py", lock,
            "python/backend", "python/fork/ytmusicapi", f"{FORK_INFO}/METADATA", f"{FORK_INFO}/licenses/LICENSE",
        ], cwd=ROOT, check=True)
        with ZipFile(src) as tracked:
            tracked.extract(lock, work)
            for name in tracked.namelist():
                backend_source = re.fullmatch(r"python/backend/(?:[\w]+/)*[\w]+\.py", name) and not any(
                    part in {"test", "tests", "test.py", "tests.py"} or part.startswith("test_")
                    for part in name.split("/")
                )
                if name in {"python/api.py", f"{FORK_INFO}/METADATA", f"{FORK_INFO}/licenses/LICENSE"} or re.fullmatch(
                    r"python/fork/ytmusicapi/(?:(?:[\w]+/)*[\w]+\.py|locales/[\w-]+/LC_MESSAGES/base\.mo)", name
                ) or backend_source:
                    tracked.extract(name, staged)

        embed = work / "embed.zip"
        urlretrieve(f"https://www.python.org/ftp/python/{PYTHON}/python-{PYTHON}-embed-amd64.zip", embed)
        with embed.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != EMBED_SHA256:
                raise RuntimeError("Unexpected embeddable CPython archive digest")
        with ZipFile(embed) as archive:
            archive.extractall(pybin)
        (pybin / "python313._pth").write_text("python313.zip\n.\nLib/site-packages\n..\nimport site\n", encoding="ascii")

        # Use the full host interpreter, not pip/get-pip in the bundle.
        site = pybin / "Lib/site-packages"
        subprocess.run([
            sys.executable, "-m", "pip", "install", "--disable-pip-version-check", "--no-compile",
            "--only-binary=:all:", "--require-hashes", "--no-deps",
            "--target", site, "-r", work / lock,
        ], check=True)
        # Host pip's generated command-line stubs refer to the build machine's Python.
        records = list(site.glob("*.dist-info/RECORD"))
        for directory in (site / "Scripts", site / "bin"):
            if directory.is_dir():
                shutil.rmtree(directory)
        decoder = tools / "ffmpeg.exe"
        decoder_source = site / "imageio_ffmpeg/binaries/ffmpeg-win-x86_64-v7.1.exe"
        decoder_source_name = decoder_source.relative_to(site).as_posix()
        decoder_source.rename(decoder)
        decoder_name = Path(os.path.relpath(decoder, site)).as_posix()
        with decoder.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").digest()
        decoder_hash = "sha256=" + base64.urlsafe_b64encode(digest).rstrip(b"=").decode("ascii")
        decoder_size = str(decoder.stat().st_size)
        decoder_recorded = False
        for record in records:
            changed = False
            updated = []
            with record.open(encoding="utf-8", newline="") as stream:
                for row in csv.reader(stream):
                    # pip --target can omit these generated files but retain their installer paths.
                    if row and re.fullmatch(
                        r"(?:\.\./){2}(?:bin|Scripts)/[^/\\]+\.exe", row[0], re.IGNORECASE
                    ):
                        changed = True
                        continue
                    if row and row[0] == decoder_source_name:
                        row = [decoder_name, decoder_hash, decoder_size]
                        decoder_recorded = changed = True
                    updated.append(row)
            if changed:
                with record.open("w", encoding="utf-8", newline="") as stream:
                    csv.writer(stream, lineterminator="\n").writerows(updated)
        if not decoder_recorded:
            raise RuntimeError("Missing imageio-ffmpeg RECORD entry")
        notices = tools / "ffmpeg-licenses"
        notices.mkdir()
        ffmpeg_source = "https://github.com/FFmpeg/FFmpeg/tree/n7.1"
        with (notices / "BUILD.txt").open("wb") as info:
            info.write((
                "Unmodified FFmpeg executable distributed by imageio-ffmpeg 0.6.0.\n"
                "Distribution: https://pypi.org/project/imageio-ffmpeg/0.6.0/\n"
                f"Upstream source: {ffmpeg_source}\n\n"
            ).encode("ascii"))
            info.flush()
            for option in ("-version", "-L"):
                subprocess.run([decoder, option], stdout=info, stderr=subprocess.STDOUT, check=True)
        for name in ("LICENSE.md", "COPYING.GPLv2", "COPYING.GPLv3", "COPYING.LGPLv2.1", "COPYING.LGPLv3"):
            urlretrieve(f"https://raw.githubusercontent.com/FFmpeg/FFmpeg/n7.1/{name}", notices / name)

        # Publish only a complete payload; failed staging leaves the destination untouched.
        existed = output.exists()
        if existed:
            output.rmdir()
        try:
            staged.replace(output)
        except OSError:
            # Best-effort rollback preserves the publication error and never replaces a new target.
            if existed:
                try:
                    output.mkdir(exist_ok=False)
                except OSError:
                    pass
            raise


def bundle(executable: Path, output: Path) -> None:
    with tempfile.TemporaryDirectory() as tmp:
        staged = Path(tmp) / "portable"
        stage(executable, staged)
        output.parent.mkdir(parents=True, exist_ok=True)
        with ZipFile(output, "x", ZIP_DEFLATED, compresslevel=6) as archive:
            for path in sorted(staged.rglob("*")):
                if path.is_file():
                    archive.write(path, path.relative_to(staged))


if __name__ == "__main__":
    if sys.argv[1] == "--stage":
        stage(Path(sys.argv[2]), Path(sys.argv[3]))
    else:
        bundle(Path(sys.argv[1]), Path(sys.argv[2]))
