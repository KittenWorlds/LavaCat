#!/usr/bin/env python3
"""Collect #30 Linux page and renderer observations from versioned local fixtures."""
import argparse
from collections import deque
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import select
import subprocess
import tempfile
from threading import Thread

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
LEVELS = ("ok", "degraded", "broken")
ENGINES = {"quickjs": "quickjs-ng", "boa": "boa"}


def cases():
    rows = json.loads((HERE / "local.json").read_text(encoding="utf-8"))
    if len(rows) != 20 or len({c["id"] for c in rows}) != len(rows):
        raise ValueError("expected 20 distinct cases")
    if len({c["path"] for c in rows}) != len(rows):
        raise ValueError("duplicate fixture path")
    for case in rows:
        if (not re.fullmatch("[a-z0-9-]+", case["id"])
                or not re.fullmatch("/[a-zA-Z0-9/.-]+", case["path"])
                or "//" in case["path"] or ".." in case["path"]
                or not case["marker"] or case["baseline"] not in LEVELS
                or type(case.get("exact", False)) is not bool
                or type(case.get("scroll", False)) is not bool
                or type(case["images"]) is not int or case["images"] < 0
                or type(case.get("areas", 0)) is not int or case.get("areas", 0) < 0
                or (case["baseline"] != "ok" and not case.get("reason"))):
            raise ValueError("invalid fixture or unexplained baseline")
    return rows


def build(package, feature, selector, name):
    # Different Cargo invocations keep the observer independent of the engine.
    command = ["cargo", "build", "--locked", "-p", package, "--no-default-features",
               "--features", feature, selector, name, "--message-format=json-render-diagnostics"]
    result = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, check=True)
    artifacts = (json.loads(line) for line in result.stdout.splitlines())
    executable, = (item["executable"] for item in artifacts
                   if item["reason"] == "compiler-artifact"
                   and item["target"]["name"] == name and item["executable"])
    return executable


def drivers():
    runners = {engine: build("lavacat-jsrunner", feature, "--bin", f"lavacat-jsrunner-{feature}")
               for feature, engine in ENGINES.items()}
    observer = build("lavacat-chrome", "window", "--example", "local_compat")
    return observer, runners


@contextmanager
def acceptance_server():
    # Bind an ephemeral port in the server, without releasing and rebinding it.
    output = None
    with subprocess.Popen(
        ["node", "tools/acceptance/server.cjs"], cwd=ROOT,
        stdout=subprocess.PIPE, text=True, env=dict(os.environ, PORT="0"),
    ) as server:
        try:
            if not select.select([server.stdout], [], [], 8)[0]:
                raise RuntimeError("local server did not start")
            origin = server.stdout.readline().strip().removeprefix("LavaCat acceptance server: ")
            if not re.fullmatch(r"http://127\.0\.0\.1:[1-9][0-9]{0,4}", origin):
                raise RuntimeError("local server failed to bind")
            # Drain request logging even if the suite exceeds the pipe capacity.
            output = Thread(target=deque, args=(server.stdout, 0), daemon=True)
            output.start()
            yield origin, server
        finally:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()
            if output is not None:
                output.join()


def assess(case, engine, metrics):
    counts = ("ink_pixels", "images", "dom_nodes", "layout_nodes", "overflow_boxes",
              "scroll_areas", "secondary_font_glyphs", "script_errors", "first_frame_ms",
              "peak_page_kib")
    if (not isinstance(metrics, dict) or metrics.get("engine") != engine
            or type(metrics.get("marker")) is not bool
            or any(type(metrics.get(k)) is not int or metrics[k] < 0 for k in counts)
            or "scroll_p95_us" not in metrics
            or (metrics["scroll_p95_us"] is not None and
                (type(metrics["scroll_p95_us"]) is not int or metrics["scroll_p95_us"] < 0))):
        return "broken", ["incomplete or wrong engine observations"]
    if not all(metrics[k] for k in ("layout_nodes", "dom_nodes", "peak_page_kib", "ink_pixels")):
        return "broken", ["missing first frame or observations"]
    gaps = []
    if not metrics["marker"]:
        gaps.append("missing text")
    if metrics["images"] < case["images"]:
        gaps.append("missing image")
    if metrics["script_errors"]:
        gaps.append("script error")
    if metrics["scroll_areas"] < case.get("areas", 0):
        gaps.append("missing scroll area")
    if case.get("scroll") and metrics["scroll_p95_us"] is None:
        gaps.append("lost page scroll")
    return ("degraded" if gaps else "ok"), gaps


def measure(command, case, engine, screenshot, timeout=60):
    matching = "exact" if case.get("exact") else "contains"
    try:
        result = subprocess.run(
            [*command, case["path"], case["marker"], matching, screenshot],
            cwd=ROOT, capture_output=True, timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        return {}, "broken", ["timeout"]
    if result.returncode:
        failure = "crash" if result.returncode < 0 else "probe failed"
        return {}, "broken", [failure]
    if not screenshot.is_file():
        return {}, "broken", ["missing screenshot"]
    with screenshot.open("rb") as png:
        # Reject interrupted writes, including files with a valid signature only.
        if png.read(16) != b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR":
            return {}, "broken", ["invalid screenshot"]
        png.seek(-12, os.SEEK_END)
        if png.read() != bytes.fromhex("00000000 49454e44 ae426082"):
            return {}, "broken", ["invalid screenshot"]
    try:
        metrics = json.loads(result.stdout)
        status, gaps = assess(case, engine, metrics)
    except (ValueError, KeyError, AttributeError, TypeError):
        return {}, "broken", ["incomplete observations"]
    return metrics, status, gaps


def summary(rows):
    lines = ["## LavaCat local compatibility", "",
             "| Engine | Fixture | Status | First frame (ms) | Scroll p95 (µs) | Peak page RSS (KiB) | Detail |",
             "| --- | --- | --- | ---: | ---: | ---: | --- |"]
    for row in rows:
        m = row["metrics"]
        first = m.get("first_frame_ms", "—")
        scroll = m.get("scroll_p95_us")
        peak = m.get("peak_page_kib", "—")
        detail = ", ".join(row["gaps"]) or "—"
        if row.get("reason"):
            detail += " (" + row["reason"] + ")"
        label = row["status"] + (" (regression)" if row["regression"] else "")
        lines.append(f"| {row['engine']} | {row['id']} | {label} | {first} | "
                     f"{scroll if scroll is not None else '—'} | {peak} | {detail} |")
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, help="new directory for PNG, JSON and Markdown")
    args = parser.parse_args()
    manifest = cases()
    if args.output:
        out = args.output.resolve()
        out.mkdir(parents=True)
    else:
        (ROOT / ".workbuddy").mkdir(exist_ok=True)
        out = Path(tempfile.mkdtemp(prefix="compat-", dir=ROOT / ".workbuddy"))
    print(f"Writing {out}", flush=True)
    observer, runners = drivers()
    rows = []
    with acceptance_server() as (origin, server):
        for engine, runner in runners.items():
            (out / engine).mkdir()
            for case in manifest:
                if server.poll() is not None:
                    raise RuntimeError("fixture server stopped")
                image = out / engine / (case["id"] + ".png")
                metrics, status, gaps = measure([observer, runner, origin], case, engine, image)
                regression = LEVELS.index(status) > LEVELS.index(case["baseline"])
                rows.append(dict(id=case["id"], engine=engine, group=case["group"], status=status,
                                 baseline=case["baseline"], reason=case.get("reason"),
                                 regression=regression, gaps=gaps, metrics=metrics))
                print(engine, case["id"], status, *gaps, flush=True)
    finish(manifest, rows, out)


def finish(manifest, rows, out):
    planned = {(engine, case["id"]) for case in manifest for engine in ENGINES.values()}
    if len(rows) != len(planned) or {(r["engine"], r["id"]) for r in rows} != planned:
        raise SystemExit("incomplete engine and fixture matrix")
    report = summary(rows)
    (out / "report.json").write_text(json.dumps(rows, indent=2) + "\n", encoding="utf-8")
    (out / "summary.md").write_text(report, encoding="utf-8")
    if any(row["regression"] for row in rows):
        raise SystemExit("local compatibility regressed")


if __name__ == "__main__":
    main()
