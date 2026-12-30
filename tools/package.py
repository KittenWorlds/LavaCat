#!/usr/bin/env python3
"""Build a native window and both runners, then test the unpacked archive."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def build(package, feature, binary, flags):
    # Use Cargo's exact artifact path, including any custom target directory.
    result = subprocess.run(
        ["cargo", "build", "--locked", "-p", package, "--no-default-features",
         "--features", feature, "--bin", binary,
         "--message-format=json-render-diagnostics", *flags],
        cwd=ROOT, stdout=subprocess.PIPE, check=True,
    )
    artifacts = (json.loads(line) for line in result.stdout.splitlines())
    path, = (Path(item["executable"]) for item in artifacts
             if item["reason"] == "compiler-artifact"
             and item["target"]["name"] == binary and item["executable"])
    if path.is_symlink() or not path.is_file():
        raise RuntimeError(f"missing regular executable for {binary}")
    return path


def contents(stage, flags):
    window = build("lavacat-chrome", "window", "lavacat", flags)
    files = {window.name: window}
    for engine in ("quickjs", "boa"):
        runner = build("lavacat-jsrunner", f"{engine},svg", f"lavacat-jsrunner-{engine}", flags)
        # The release profile strips during the build. Never modify the
        # binary after asking it to describe and hash its own final bytes.
        manifest = stage / (runner.name + ".runner.json")
        manifest.write_bytes(subprocess.check_output([runner, "--manifest"], timeout=30))
        files["runners/" + runner.name] = runner
        files["runners/" + manifest.name] = manifest
    return files


def write_archive(path, files, level):
    with tarfile.open(path, "w:gz", dereference=True, compresslevel=level) as archive:
        for name, source in files.items():
            info = archive.gettarinfo(str(source), arcname=name)
            info.mode = 0o644 if name.endswith(".runner.json") else 0o755
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            with source.open("rb") as stream:
                archive.addfile(info, stream)


def test_archive(path, root, expected):
    # Read only the five regular files from the archive just built here.
    with tarfile.open(path, "r:gz") as archive:
        if sorted(archive.getnames()) != sorted(expected):
            raise ValueError("unexpected archive contents")
        for item in archive:
            if not item.isfile():
                raise ValueError("non-file entry in package")
            target = root / item.name
            target.parent.mkdir(parents=True, exist_ok=True)
            with archive.extractfile(item) as source, target.open("xb") as dest:
                shutil.copyfileobj(source, dest)
            target.chmod(item.mode)
    subprocess.run(
        ["cargo", "test", "--locked", "-p", "lavacat-jsrunner",
         "--no-default-features", "--features", "controller",
         "--test", "installed_package", "--", "--ignored", "--nocapture"],
        cwd=ROOT, env=dict(os.environ, LAVACAT_TEST_PACKAGE=str(root)), check=True,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / ".workbuddy/dist")
    parser.add_argument("--target", help="native Rust host triple expected by the build job")
    parser.add_argument("--debug", action="store_true", help="local CI smoke build only")
    args = parser.parse_args()
    version = subprocess.check_output(["rustc", "-vV"], text=True, cwd=ROOT)
    host, = (line.removeprefix("host: ") for line in version.splitlines()
             if line.startswith("host: "))
    if args.target and args.target != host:
        parser.error(f"package tests must run on the target host ({host})")
    flags = [] if args.debug else ["--release"]
    if args.target:
        flags.extend(["--target", host])
    name = ("lavacat-debug-" if args.debug else "lavacat-") + host + ".tar.gz"
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out) as work:
        stage = Path(work)
        files = contents(stage, flags)
        path = stage / name
        write_archive(path, files, 1 if args.debug else 9)
        test_archive(path, stage / "unpacked", files)
        digest = hashlib.sha256()
        with path.open("rb") as stream:
            for block in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(block)
        checksum = stage / (name + ".sha256")
        checksum.write_bytes(f"{digest.hexdigest()}  {name}\n".encode("ascii"))
        path.replace(out / name)
        checksum.replace(out / checksum.name)
        print(f"verified {out / name}")


if __name__ == "__main__":
    main()
