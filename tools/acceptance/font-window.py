#!/usr/bin/env python3
"""Linux page isolation, navigation policy and K4-3 through K4-5 in Xvfb."""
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


def close_window(browser):
    if browser.poll() is not None:
        return
    try:
        xdo("key", "--clearmodifiers", "ctrl+w")
        browser.wait(timeout=5)
    except (OSError, subprocess.SubprocessError):
        stop(browser)
        raise


def children(pid):
    result = subprocess.run(
        ["pgrep", "-P", str(pid)], text=True, capture_output=True, timeout=3
    )
    if result.returncode not in (0, 1):
        result.check_returncode()
    return set(result.stdout.split())


def status(pid):
    lines = Path(f"/proc/{pid}/status").read_text().splitlines()
    return dict(line.split(":", 1) for line in lines)


def pages(browser):
    # Limit discovery to the test window's own supervised descendants.
    result = set()
    for supervisor in children(browser.pid):
        parent = status(supervisor)
        for pid in children(supervisor):
            page = status(pid)
            names = page["NSpid"].split()
            if (page["PPid"].strip() == supervisor and len(names) >= 2
                    and names[0] == pid and names[-1] == "1"
                    and int(page["NoNewPrivs"]) == 1 and int(page["Seccomp"]) == 2
                    and int(page["Seccomp_filters"]) > int(parent["Seccomp_filters"])
                    and all(int(page[name], 16) == 0
                            for name in ("CapEff", "CapPrm", "CapInh", "CapAmb"))):
                result.add(pid)
    return result


def check_isolation(browser):
    first = ready(lambda: pages(browser), browser, "verified page")
    assert len(first) == 1
    for key in ("F6", "F6"):
        xdo("key", "--clearmodifiers", key)

        def replaced(old=first):
            current = pages(browser)
            if len(current) == 1 and current.isdisjoint(old):
                return current
            return None

        first = ready(replaced, browser, "verified engine replacement")
        time.sleep(0.4)

    def parked():
        current = pages(browser)
        return len(current) == 2 and current.isdisjoint(first)

    xdo("key", "--clearmodifiers", "ctrl+t")
    ready(parked, browser, "verified background page")
    time.sleep(0.4)
    xdo("key", "--clearmodifiers", "ctrl+w")
    ready(lambda: len(pages(browser)) == 1, browser, "verified promoted page")
    print("T2: verified Linux page, both engine switches, background and promotion", flush=True)


def check_recovery(browser, window):
    import resource

    def count(value):
        ready(lambda: f"JsRunner {value} -" in xdo("getwindowname", window),
              browser, f"committed count {value}")

    def click():
        xdo("mousemove", "--window", window, "145", "165", "click", "1")

    address(SITE + "/jsrunner.html")
    count(0)
    click()
    count(1)
    before = stats().get("/jsrunner.html", 0)
    first = ready(lambda: pages(browser), browser, "verified page before RSS limit")
    assert len(first) == 1
    pid = int(next(iter(first)))
    # Only the verified descendant of this test window. Lower its existing
    # budget, leave the browser, the supervisor and the host untouched.
    for kind, maximum in ((resource.RLIMIT_AS, 2 << 30), (resource.RLIMIT_RSS, 1 << 30),
                          (resource.RLIMIT_CPU, 60), (resource.RLIMIT_NOFILE, 256),
                          (resource.RLIMIT_CORE, 0)):
        soft, hard = resource.prlimit(pid, kind)
        assert 0 <= soft == hard <= maximum
    assert pages(browser) == first
    resource.prlimit(pid, resource.RLIMIT_RSS, (1 << 20, 1 << 20))

    def restored():
        active = pages(browser)
        return len(active) == 1 and active.isdisjoint(first)

    ready(restored, browser, "isolated checkpoint replacement")
    count(1)
    click()
    count(2)
    assert before > 0 and stats().get("/jsrunner.html", 0) == before
    print("T5: RSS termination, verified replacement, count 1 -> 2 without refetch", flush=True)


def address(url):
    xdo("key", "--clearmodifiers", "ctrl+l")
    time.sleep(0.2)
    xdo("type", "--clearmodifiers", "--delay", "25", url)
    xdo("key", "--clearmodifiers", "Return")


def start(stack, executable, origin):
    env = os.environ.copy()
    env.pop("LAVACAT_ACCEPTANCE_ORIGIN", None)
    if origin is not None:
        env["LAVACAT_ACCEPTANCE_ORIGIN"] = origin
    browser = subprocess.Popen([executable], cwd=ROOT, env=env)
    stack.callback(close_window, browser)
    window = ready(
        lambda: xdo("search", "--onlyvisible", "--name", "LavaCat"),
        browser, "window",
    ).splitlines()[0]
    xdo("windowfocus", "--sync", window)
    time.sleep(1)
    return browser, window


def check_installed(browser, window, executable):
    # Only inspect this window's own verified descendants. No development
    # fallback executable may satisfy the installed-package smoke test.
    def running(engine):
        active = pages(browser)
        if len(active) != 1:
            return False
        pid = next(iter(active))
        argv0 = Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0", 1)[0]
        expected = executable.parent / "runners" / f"lavacat-jsrunner-{engine}"
        return argv0 == os.fsencode(expected)

    def painted():
        # reject_navigation sets the title before the first frame arrives.
        # F6 is ignored until that frame exists. Look for dark text on the
        # light body below the toolbar, well away from any diagnostic panel.
        pixels = subprocess.check_output(
            ["import", "-window", window, "-crop", "420x130+18+55", "-depth", "8", "gray:-"],
            timeout=5,
        )
        return sum(value < 128 for value in pixels) > 100 and pixels.count(255) > len(pixels) // 2

    ready(painted, browser, "painted blocked navigation")
    ready(lambda: running("quickjs"), browser, "installed QuickJS")
    for engine in ("boa", "quickjs"):
        xdo("key", "--clearmodifiers", "F6")
        ready(lambda: running(engine), browser, f"installed {engine}")
    print("Package: verified installed QuickJS -> Boa -> QuickJS", flush=True)


def check_closed(executable, origin=None):
    with ExitStack() as stack:
        browser, window = start(stack, executable, origin)
        before = stats().get("/policy.html", 0)
        address(SITE + "/policy.html")
        ready(lambda: "网络访问受限" in xdo("getwindowname", window),
              browser, "blocked navigation")
        time.sleep(0.8)
        if stats().get("/policy.html", 0) != before:
            raise AssertionError("closed browser contacted the test site")
        ready(lambda: pages(browser), browser, "verified internal document")
        print("T6: navigation rejected before HTTP", flush=True)
        if origin is not None:
            check_installed(browser, window, executable)
            if stats().get("/policy.html", 0) != before:
                raise AssertionError("installed window contacted the blocked site")


def check_local(browser, window):
    address(SITE + "/policy.html")
    ready(lambda: "本机脚本已执行" in xdo("getwindowname", window),
          browser, "approved local script")
    counts = stats()
    if counts.get("/policy-redirect.js") != 1 or counts.get("/policy-blocked.js", 0):
        raise AssertionError("unexpected script redirect counts")
    print("T6: local JS ran, cross-origin redirect received zero requests", flush=True)


def check_box_pixels(browser, window):
    # CSS-2. Check the presented X11 image after the page's RGBA8 frame
    # has passed through the browser's wgpu surface, including BGRA layouts.
    address(SITE + "/platform/rem-box.html")
    ready(lambda: "rem 盒" in xdo("getwindowname", window), browser, "CSS-2")

    def painted(unit):
        pixels = subprocess.check_output(
            ["import", "-window", window, "-crop", "448x360+0+0", "-depth", "8", "rgb:-"],
            timeout=5,
        )
        stride = 448 * 3
        if len(pixels) != stride * 360:
            raise AssertionError("expected a 448x360 RGB crop")
        # The two rows are independently styled with rem and px. Check
        # solid fills only, without font edges or antialiased corners.
        pale = bytes.fromhex("d5f1fc")
        block = bytes.fromhex("142b39") * (11 * unit // 2)
        pad = pale * (unit // 2)
        band = pad + block + pale * unit + block + pad
        left = 3 * (24 + unit)
        rows = [y for y in range(360) if pixels.startswith(band, y * stride + left)]
        if not rows:
            return False
        top = rows[0]
        expected = [top + offset + i for offset in (0, 3 * unit) for i in range(2 * unit)]
        return rows == expected and bytes.fromhex("115b84") * 80 in pixels

    for unit in (20, 24):
        if unit == 24:
            xdo("mousemove", "--window", window, "48", "76", "click", "1")
        ready(lambda: painted(unit), browser, f"CSS-2 sRGB colors and {unit}px gap")
    print("CSS-2: presented sRGB colors and rem/px rows at 20px and 24px", flush=True)


def check_svg_pixels(browser, window):
    # SVG-1 measures the presented image, including the transparent gutters.
    address(SITE + "/platform/svg-image.html")
    ready(lambda: "SVG 图片" in xdo("getwindowname", window), browser, "SVG-1")

    def painted():
        pixels = subprocess.check_output(
            ["import", "-window", window, "-crop", "480x360+0+0", "-depth", "8", "rgb:-"],
            timeout=5,
        )
        stride = 480 * 3
        if len(pixels) != stride * 360:
            raise AssertionError("expected a 480x360 RGB crop")
        left, right = bytes.fromhex("14776b"), bytes.fromhex("f9ac35")
        pale = bytes.fromhex("e2eaf2")
        small = left * 20 + right * 20
        wide = pale * 20 + left * 40 + right * 40 + pale * 20
        rows = [pixels[i:i+stride] for i in range(0, len(pixels), stride)]
        spans = [row for row in rows if row.count(wide) == 2]
        # A short run also occurs at the center join of each wide icon.
        return (len(spans) >= 45 and any(row.count(small) == 3 for row in spans)
                and any(pale * 120 in row for row in rows)
                and bytes.fromhex("d7154c") * 20 not in pixels)

    ready(painted, browser, "SVG-1 intrinsic size, meet and blocked image")
    counts = stats()
    for filename, expected in (("static.svg", 1), ("blocked.svg", 1), ("forbidden-image.png", 0)):
        if counts.get("/platform/" + filename, 0) != expected:
            raise AssertionError(f"unexpected SVG image request count for {filename}")
    print("SVG-1: target sizes, 20px gutters, one request per URL, no nested request", flush=True)


def favicon_pixels(window):
    pixels = subprocess.check_output(
        ["import", "-window", window, "-crop", "16x16+104+10", "-depth", "8", "rgb:-"],
        timeout=5,
    )
    if len(pixels) != 16 * 16 * 3:
        raise AssertionError("expected the 16px address bar icon")
    return pixels


def check_svg_favicon(browser, window):
    # SVG-2 reads the address bar itself, outside the page's content area.
    valid = "/platform/svg-favicon.html"
    blocked = "/platform/svg-favicon-blocked.html"
    icon = "/platform/static.svg"
    bad = "/platform/blocked.svg"
    before = stats()

    def painted():
        pixels = favicon_pixels(window)
        band = bytes.fromhex("14776b") * 8 + bytes.fromhex("f9ac35") * 8
        if bytes.fromhex("d7154c") * 6 in pixels:
            raise AssertionError("blocked SVG favicon was rendered")
        # Two central pixels in the white circle, excluding its antialiased edge.
        center = (8 * 16 + 7) * 3
        return pixels.count(band) >= 8 and pixels[center:center+6] == b"\xff" * 6

    def expect(path, delta):
        return stats().get(path, 0) == before.get(path, 0) + delta

    address(SITE + valid)
    ready(lambda: "SVG 地址栏图标" in xdo("getwindowname", window) and painted(),
          browser, "SVG-2 first icon")
    if not expect(icon, 1):
        raise AssertionError("expected one SVG favicon request")
    address(SITE + blocked)
    ready(lambda: "SVG 图标拒绝内部引用" in xdo("getwindowname", window) and expect(bad, 1),
          browser, "SVG-2 rejected icon")
    ready(lambda: not painted(), browser, "SVG-2 cleared old icon")
    address(SITE + valid)
    ready(lambda: expect(valid, 2) and painted(), browser, "SVG-2 cached icon")
    xdo("key", "--clearmodifiers", "F5")
    ready(lambda: expect(valid, 3) and "SVG 地址栏图标" in xdo("getwindowname", window)
          and painted(), browser, "SVG-2 refreshed icon")
    if not expect(icon, 1) or stats().get("/platform/forbidden-image.png", 0):
        raise AssertionError("repeated icon load or unapproved nested request")
    print("SVG-2: 16px address bar icon, stale icon cleared, positive cache hit", flush=True)


def check_late_favicon(browser, window):
    # SVG-4. No timer races: release each response after observing its
    # request. The second request is a barrier for handling the first reply.
    old, new = "/platform/late-old.svg", "/platform/late-new.svg"
    first, second = "/platform/svg-favicon-old.html", "/platform/svg-favicon-new.html"
    red, green = bytes.fromhex("be2554") * 16, bytes.fromhex("116652") * 16

    def release(icon):
        with HTTP.open(SITE + "/release" + icon, data=b"", timeout=2) as response:
            if response.status != 204:
                raise AssertionError(f"icon was not held: {icon}")

    def visit(path, title, count):
        address(SITE + path)
        ready(lambda: stats().get(path) == count and title in xdo("getwindowname", window),
              browser, f"SVG-4 {path} visit {count}")

    visit(first, "SVG 旧页图标", 1)
    ready(lambda: stats().get(old) == 1, browser, "SVG-4 held old request")
    visit(second, "SVG 新页图标", 1)
    if stats().get(new, 0):
        raise AssertionError("a second favicon job ran while the first was busy")
    release(old)
    ready(lambda: stats().get(new) == 1, browser, "SVG-4 held new request")
    pixels = favicon_pixels(window)
    if red in pixels or green in pixels:
        raise AssertionError("premature icon or stale response on new page")
    release(new)
    ready(lambda: favicon_pixels(window) == green * 16, browser, "SVG-4 new icon")

    # The stale result must not have entered the session cache. The same
    # URL now decodes successfully, while the new icon is reused on return.
    visit(first, "SVG 旧页图标", 2)
    ready(lambda: favicon_pixels(window) == red * 16, browser, "SVG-4 retried old icon")
    visit(second, "SVG 新页图标", 2)
    ready(lambda: favicon_pixels(window) == green * 16, browser, "SVG-4 reused new icon")
    counts = stats()
    for key, expected in ((old, 2), (new, 1), (first, 2), (second, 2)):
        if counts.get(key) != expected:
            raise AssertionError(f"{key} expected {expected}, got {counts.get(key)}")
    print("SVG-4: stale reply dropped, old=2, new=1, both 16px icons verified", flush=True)


def check_svg_layout(browser, window):
    # SVG-5. Measure the container and the next sibling on the presented
    # frame. The empty SVG has only a viewBox, and no specified CSS size.
    address(SITE + "/platform/svg-layout.html")
    ready(lambda: "SVG 可用宽度" in xdo("getwindowname", window), browser, "SVG-5")

    def painted(width):
        pixels = subprocess.check_output(
            ["import", "-window", window, "-crop", "400x280+0+0", "-depth", "8", "rgb:-"],
            timeout=5,
        )
        stride = 400 * 3
        if len(pixels) != stride * 280:
            raise AssertionError("expected a 400x280 RGB crop")
        rows = [pixels[i:i+stride] for i in range(0, len(pixels), stride)]
        band = bytes.fromhex("14776b") * width + bytes.fromhex("ffffff")
        marker = bytes.fromhex("f9ac35") * 320
        green = [y for y, row in enumerate(rows) if row.startswith(band, 24 * 3)]
        orange = [y for y, row in enumerate(rows) if row.startswith(marker, 24 * 3)]
        return (len(orange) == 8 and
                green == list(range(orange[0] - width // 4, orange[0])))

    for index, width in enumerate((320, 192, 320)):
        if index:
            xdo("mousemove", "--window", window, "48", "76", "click", "1")
        ready(lambda: painted(width), browser, f"SVG-5 width {width}")
    print("SVG-5: viewBox only, 320x80 -> 192x48 -> 320x80, sibling followed", flush=True)


def check_inline_svg(browser, window):
    # SVG-6. Read the frame after display, including meet gutters, the cat's
    # eye and the distinct vertical radii of the two transformed circles.
    address(SITE + "/platform/svg-inline.html")
    ready(lambda: "SVG 内联图标" in xdo("getwindowname", window), browser, "SVG-6")

    def painted(color):
        pixels = subprocess.check_output(
            ["import", "-window", window, "-crop", "120x400+24+0", "-depth", "8", "rgb:-"],
            timeout=5,
        )
        stride = 120 * 3
        if len(pixels) != stride * 400:
            raise AssertionError("expected a 120x400 RGB crop")
        pale, orange = bytes.fromhex("e2eaf2"), bytes.fromhex("f9ac35")
        rows = [pixels[i:i+stride] for i in range(0, len(pixels), stride)]
        band = pale * 20 + color * 80 + pale * 20
        if band not in rows:
            return False
        top = rows.index(band)
        if top + 256 > len(rows):
            return False

        def pixel(x, y):
            return rows[top + y][3*x:3*x+3]

        return (pixel(60, 34) == b"\xff" * 3 and pixel(50, 40) == color
                and pixel(60, 95) == color and pixel(60, 120) == orange
                and pixel(60, 175) == orange and pixel(5, 175) == color
                and rows[top+240:top+256] == [pale * 120] * 16
                and bytes.fromhex("d7154c") * 20 not in pixels)

    for index, color in enumerate(("14776b", "7b3d9c", "14776b")):
        if index:
            xdo("mousemove", "--window", window, "48", "57", "click", "1")
        ready(lambda: painted(bytes.fromhex(color)), browser, f"SVG-6 {color}")
    assert_svg_inert()
    print("SVG-6: inline meet/none/slice, currentColor twice, malformed image omitted", flush=True)


def check_stroke_svg(browser, window):
    # SVG-7. Distinguish all three caps and joins in the final composited frame.
    address(SITE + "/platform/svg-stroke.html")
    ready(lambda: "SVG 描边样式" in xdo("getwindowname", window), browser, "SVG-7")

    def painted(trimmed):
        pixels = subprocess.check_output(
            ["import", "-window", window, "-crop", "192x360+24+0", "-depth", "8", "rgb:-"],
            timeout=5,
        )
        stride = 192 * 3
        if len(pixels) != stride * 360:
            raise AssertionError("expected a 192x360 RGB crop")
        rows = [pixels[i:i+stride] for i in range(0, len(pixels), stride)]
        pale, green, purple = map(bytes.fromhex, ("e2eaf2", "14776b", "7b3d9c"))
        if pale * 192 not in rows:
            return False
        top = rows.index(pale * 192)
        if top + 156 > len(rows):
            return False

        def pixel(x, y):
            return rows[top + y][3*x:3*x+3]

        return (pixel(24, 12) == (green if trimmed else pale)
                and pixel(12, 20) == pale and pixel(12, 48) == green
                and pixel(6, 42) == pale and pixel(174, 70) == green
                and pixel(185, 81) == green
                and pixel(24, 40) == pale and pixel(25, 48) == green
                and pixel(24, 68) == green and pixel(167, 83) == green
                and pixel(32, 100) == (pale if trimmed else purple)
                and pixel(32, 106) == (pale if trimmed else purple)
                and pixel(96, 100) == pale and pixel(96, 106) == purple
                and pixel(160, 106) == pale and pixel(160, 112) == purple)

    for index, state in enumerate((False, True, False)):
        if index:
            xdo("mousemove", "--window", window, "48", "57", "click", "1")
        ready(lambda: painted(state), browser, f"SVG-7 trim={state}")
    print("SVG-7: butt/round/square, zero-length caps, miter/round/bevel, limit twice", flush=True)


def check_svg_dashes(browser, window):
    # SVG-8. Compare full on/off rows, including the repeated odd list.
    address(SITE + "/platform/svg-dashes.html")
    ready(lambda: "SVG 虚线图案" in xdo("getwindowname", window), browser, "SVG-8")

    def painted(shifted=False):
        data = subprocess.check_output(
            ["import", "-window", window, "-crop", "160x240+24+0", "-depth", "8", "rgb:-"],
            timeout=5,
        )
        stride = 160 * 3
        if len(data) != stride * 240:
            raise AssertionError("expected a 160x240 RGB crop")
        rows = [data[i:i+stride] for i in range(0, len(data), stride)]
        pale, green, purple = map(bytes.fromhex, ("e2eaf2", "14776b", "7b3d9c"))
        if pale * 160 not in rows:
            return False
        top = rows.index(pale * 160)
        if top + 96 > len(rows):
            return False
        second = green*4 + pale*4 + green*8
        first = second if shifted else green*12 + pale*4
        third = green*4 + pale*12 if shifted else green*8 + pale*8
        for y, pattern in [(16, first), (36, second), (56, third)]:
            if rows[top+y] != pale*8 + pattern*9 + pale*8:
                return False
        dots = rows[top+76]
        return all(dots[x*3:x*3+3] == ink for x, ink in
                   [(8, purple), (16, pale), (24, purple), (136, purple), (144, pale)])

    ready(painted, browser, "SVG-8 dashed rows and dots")
    if stats().get("/platform/dashes.svg") != 1:
        raise AssertionError("expected one external dashed SVG request")
    print("SVG-8: inherited dashes, phase, odd repeat and zero-length dots", flush=True)

    # SVG-9. The same rows now come from CSS on an inline subtree.
    path = "/platform/svg-dashes-inline.html"
    address(SITE + path)
    ready(lambda: "SVG 内联虚线" in xdo("getwindowname", window), browser, "SVG-9")
    for index, shifted in enumerate((False, True, False)):
        if index:
            xdo("mousemove", "--window", window, "48", "57", "click", "1")
        ready(lambda: painted(shifted), browser, f"SVG-9 shifted={shifted}")
    if stats().get(path) != 1 or stats().get("/platform/dashes.svg") != 1:
        raise AssertionError("unexpected request while restyling inline SVG")
    print("SVG-9: inline CSS dashes, offset, list replacement and restore", flush=True)


def assert_svg_inert():
    if any(n for key, n in stats().items() if key.startswith("/platform/svg-skipped-")):
        raise AssertionError("SVG integration point requested a nested resource")


def check_svg_inert(browser, window):
    # SVG-3. Only the two ordinary sibling scripts can produce this title.
    path = "/platform/svg-inert.html"
    before = stats().get(path, 0)
    address(SITE + path)
    ready(lambda: stats().get(path, 0) == before + 1 and
          "SVG 静态子树通过" in xdo("getwindowname", window),
          browser, "SVG-3 HTML siblings around static SVG")
    assert_svg_inert()
    print("SVG-3: outer HTML scripts ran, no nested resource request", flush=True)


def check(browser, window):
    def visit(path, title, *, refresh=False):
        before = stats().get(path, 0)
        if refresh:
            xdo("key", "--clearmodifiers", "F5")
        else:
            address(SITE + path)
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
            cwd=ROOT, env=dict(os.environ, PORT=str(PORT), LAVACAT_TEST_HOLD_ICONS="1"),
            stdout=subprocess.DEVNULL,
        )
        stack.callback(stop, server)
        ready(stats, server, "loopback server")
        if sys.argv[2:] == ["--release"]:
            check_closed(executable, SITE)
            return
        check_closed(executable)
        browser, window = start(stack, executable, SITE)
        check_local(browser, window)
        check_isolation(browser)
        check_recovery(browser, window)
        check_box_pixels(browser, window)
        check_svg_pixels(browser, window)
        check_svg_favicon(browser, window)
        check_svg_inert(browser, window)
        check_late_favicon(browser, window)
        check_svg_layout(browser, window)
        check_inline_svg(browser, window)
        check_stroke_svg(browser, window)
        check_svg_dashes(browser, window)
        check(browser, window)
        # Include asynchronous favicon completion after leaving the page.
        assert_svg_inert()


if __name__ == "__main__":
    main()
