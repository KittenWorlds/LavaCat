#!/usr/bin/env python3
"""K4-3 through K4-5. Run under a dedicated Xvfb with two built runners."""
import json
import os
import subprocess
import sys
import time
from contextlib import ExitStack
from pathlib import Path
from urllib.request import ProxyHandler, build_opener

ROOT = Path(__file__).resolve().parents[2]
PORT = int(os.environ.get("PORT", "18473"))
SITE = f"http://127.0.0.1:{PORT}"
HTTP = build_opener(ProxyHandler({}))
FONT = "/font/space-mono.ttf"


def xdo(*args):
    return subprocess.check_output(
        ["xdotool", *args], text=True, timeout=5
    ).strip()


def stats():
    with HTTP.open(SITE + "/stats", timeout=2) as response:
        return json.load(response)


def ready(predicate, process, stage):
    end = time.monotonic() + 25
    while time.monotonic() < end:
        if process.poll() is not None:
            raise RuntimeError(f"{stage} exited with {process.returncode}")
        try:
            result = predicate()
            if result:
                return result
        except (OSError, subprocess.CalledProcessError):
            pass
        time.sleep(0.15)
    raise RuntimeError(f"timed out waiting for {stage}")


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=3)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def check(browser, window):
    def visit(path, title, *, refresh=False):
        before = stats().get(path, 0)
        if refresh:
            xdo("key", "--clearmodifiers", "F5")
        else:
            xdo("key", "--clearmodifiers", "ctrl+l")
            time.sleep(0.2)
            xdo("type", "--clearmodifiers", "--delay", "25", SITE + path)
            xdo("key", "--clearmodifiers", "Return")
        ready(lambda: stats().get(path, 0) > before, browser, path)
        ready(lambda: title in xdo("getwindowname", window), browser, title)
        # On F5 the previous title may still be visible. The next distinct
        # navigation is also a barrier before examining the previous counts.
        time.sleep(0.8)

    def expect(path, count):
        actual = stats().get(path, 0)
        if actual != count:
            raise AssertionError(f"{path} expected {count} requests, got {actual}")

    visit("/font", "字体验收")
    visit("/font", "字体验收", refresh=True)
    visit("/font404", "404 字体页")
    visit("/font404", "404 字体页", refresh=True)
    visit("/font-policy.html", "字体缓存和重试")
    expect("/font/missing.ttf", 2)
    visit("/font-policy.html", "字体缓存和重试", refresh=True)
    visit("/font", "字体验收")
    expect(FONT, 1)
    expect("/font/broken.ttf", 2)
    expect("/font/no-store.ttf", 2)
    print("K4-3, K4-4: valid=1, missing=2, invalid=2, no-store=2", flush=True)

    visit("/font-fill.html", "字体缓存淘汰")
    counts = stats()
    for i in range(32):
        if counts.get(f"/font/slot-{i}.ttf") != 1:
            raise AssertionError(f"missing or repeated font slot {i}")
    visit("/font", "字体验收")
    expect(FONT, 2)
    visit("/font", "字体验收", refresh=True)
    visit("/font404", "404 字体页")
    expect(FONT, 2)
    print("K4-5: 32 slots filled, evicted font fetched only once more", flush=True)


def main():
    executable = Path(sys.argv[1]).resolve(strict=True)
    with ExitStack() as stack:
        server = subprocess.Popen(
            ["node", "tools/acceptance/server.cjs"],
            cwd=ROOT, env=dict(os.environ, PORT=str(PORT)),
            stdout=subprocess.DEVNULL,
        )
        stack.callback(stop, server)
        ready(stats, server, "loopback server")
        browser = subprocess.Popen([executable], cwd=ROOT)
        stack.callback(stop, browser)
        window = ready(
            lambda: xdo("search", "--onlyvisible", "--name", "LavaCat"),
            browser, "window",
        ).splitlines()[0]
        xdo("windowfocus", "--sync", window)
        time.sleep(1)
        check(browser, window)


if __name__ == "__main__":
    main()
