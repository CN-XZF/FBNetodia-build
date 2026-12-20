"""Check stage 01's Git objects directly against the original archive, without extracting."""
import hashlib
import io
from pathlib import Path
import subprocess
import zipfile


ROOT = Path(__file__).resolve().parents[1]
BASE = "99f8524731730678ebbde7c96134485b2eabee3e"
IMPORTED = "91db42eeb05f91ec0d8009fd041cd98bd218b431"
DIGEST = "1d51e273e969a982de64b165c619d1cec7e572a28c99fa27af16bd8c21a7e128"


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def check():
    if git("rev-parse", IMPORTED + "^").decode().strip() != BASE:
        raise ValueError("wrong parent of the import commit")
    git("merge-base", "--is-ancestor", IMPORTED, "HEAD")
    data = b"".join(git("show", f"{BASE}:source-part-{n:02}.bin") for n in range(3))
    if hashlib.sha256(data).hexdigest() != DIGEST:
        raise ValueError("source parts differ from the original workflow digest")
    files = {}
    for line in git("ls-tree", "-r", "-z", IMPORTED, "--", "src-build/").split(b"\0"):
        if not line:
            continue
        meta, name = line.split(b"\t", 1)
        mode, kind, oid = meta.split()
        if mode not in (b"100644", b"100755") or kind != b"blob":
            raise ValueError(f"unexpected entry {name!r}")
        files[name.decode().removeprefix("src-build/")] = oid.decode()
    count, size = 0, 0
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        for item in archive.infolist():
            if item.is_dir():
                continue
            content = archive.read(item)
            blob = f"blob {len(content)}\0".encode() + content
            if files.pop(item.filename, None) != hashlib.sha1(blob, usedforsecurity=False).hexdigest():
                raise ValueError(f"missing, duplicated or altered entry {item.filename}")
            size += len(content)
            count += 1
    if files or not count:
        raise ValueError(f"unexpected file set, {len(files)} extras")
    print(f"Verified {count} files, {size} bytes at {IMPORTED}, source SHA256 {DIGEST}")


if __name__ == "__main__":
    check()
