"""Stage a clean copy only inside the manually dispatched Windows build."""
import hashlib
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "src-build/FBNetodia"
EXE = "FengBroMusic.exe"
BINARY = SOURCE / "target/x86_64-pc-windows-msvc/release" / EXE
GUIDE = ROOT / "docs/feng-bro-music/portable-zh.txt"
LICENSES = ("ATTRIBUTION.txt", "Apache-2.0.txt", "GPL-3.0.txt", "MPL-2.0.txt",
            "NotoSansSC-OFL-1.1.txt", "Vazirmatn-OFL-1.1.txt")


def check_pe(stream):
    header = stream.read(64)
    if len(header) != 64 or header[:2] != b"MZ":
        raise ValueError("missing DOS header")
    offset, = struct.unpack_from("<I", header, 60)
    size = stream.seek(0, 2)
    if offset < 64 or offset + 26 > size:
        raise ValueError("PE offset out of bounds")
    stream.seek(offset)
    signature, machine, count, opt_size, flags, magic = struct.unpack("<4sHH12xHHH", stream.read(26))
    if (signature != b"PE\0\0" or machine != 0x8664 or magic != 0x20B or not count
            or flags & 0x2002 != 2 or opt_size < 112 or offset + 24 + opt_size + 40 * count > size):
        raise ValueError("expected an executable x64 PE32+ image")


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest().upper()


def validate_manifest(directory):
    expected = {EXE, "LICENSE", "使用说明.txt", "SHA256.txt"} | {f"licenses/{n}" for n in LICENSES}
    actual = {p.relative_to(directory).as_posix() for p in directory.rglob("*") if p.is_file()}
    if actual != expected:
        raise ValueError(f"unexpected or missing files: {sorted(expected ^ actual)}")
    for name in expected:
        path = directory / name
        if path.is_symlink() or not path.stat().st_size:
            raise ValueError(f"empty or linked file: {name}")
    digest = sha256(directory / EXE)
    if (directory / "SHA256.txt").read_text("ascii").splitlines() != [f"{digest}  {EXE}"]:
        raise ValueError("checksum or filename mismatch")
    return digest


def stage():
    commit = os.environ["GITHUB_SHA"]
    if (sys.platform != "win32" or os.environ.get("GITHUB_ACTIONS") != "true"
            or os.environ.get("GITHUB_EVENT_NAME") != "workflow_dispatch"
            or not re.fullmatch("[a-f0-9]{40}", commit)):
        raise RuntimeError("requires a manual GitHub Actions Windows build")
    with BINARY.open("rb") as stream:
        check_pe(stream)
    version = tomllib.loads((SOURCE / "Cargo.toml").read_text("utf-8"))["workspace"]["package"]["version"]
    folder = ROOT / "portable"
    folder.mkdir()
    shutil.copyfile(BINARY, folder / EXE)
    shutil.copyfile(SOURCE / "LICENSE", folder / "LICENSE")
    shutil.copytree(SOURCE / "licenses", folder / "licenses")
    guide = GUIDE.read_text("utf-8") + f"\n版本 {version}\n对应源码 https://github.com/CN-XZF/FBNetodia-build/tree/{commit}\n"
    (folder / "使用说明.txt").write_text(guide, encoding="utf-8-sig")
    (folder / "SHA256.txt").write_text(f"{sha256(BINARY)}  {EXE}\n", encoding="ascii")
    digest = validate_manifest(folder)
    with tempfile.TemporaryDirectory(dir=os.environ["RUNNER_TEMP"]) as scratch:
        data = Path(scratch) / "isolated"
        for option, expected in [("--version", f"Feng Bro Music {version}"), ("--logs", str(data / "logs"))]:
            output = subprocess.run([str(folder / EXE), option], cwd=folder, check=True, timeout=30,
                                    env={**os.environ, "FENGBROMUSIC_DATA_DIR": str(data)},
                                    encoding="utf-8", stdout=subprocess.PIPE)
            if output.stdout.strip() != expected:
                raise ValueError(f"unexpected response to {option}")
        if not (data / "logs").is_dir():
            raise ValueError("isolated logs directory missing")
    if validate_manifest(folder) != digest:
        raise ValueError("portable copy changed after smoke test")
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
        print(f"\n{EXE} {version} (PE32+ AMD64) SHA-256: `{digest}`\n", file=summary)


if __name__ == "__main__":
    stage()
