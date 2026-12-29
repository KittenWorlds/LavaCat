"""Run with python3 -B -m unittest discover -s tools/compat -v on Linux."""
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from threading import Thread
import unittest

import observe


class LocalGate(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.output = Path(work.name)
        self.budget = next(c for c in observe.cases() if c["id"] == "budget")

        self.valid = dict(engine="boa", marker=True, ink_pixels=5, images=0, dom_nodes=3,
                          layout_nodes=2, scroll_areas=0, overflow_boxes=0, script_errors=0,
                          secondary_font_glyphs=0, first_frame_ms=123, peak_page_kib=100,
                          scroll_p95_us=None)

    def test_ephemeral_server_keeps_the_port_on_cross_origin_redirects(self):
        with observe.acceptance_server() as (origin, _):
            port = int(origin.rsplit(":", 1)[1])
            self.assertGreater(port, 0)
            for host, other in [("127.0.0.1", "localhost"), ("localhost", "127.0.0.1")]:
                conn = HTTPConnection("127.0.0.1", port, timeout=5)
                try:
                    conn.request("GET", "/policy-redirect.js", headers={"Host": f"{host}:{port}"})
                    response = conn.getresponse()
                    self.assertEqual(response.status, 302)
                    self.assertEqual(response.getheader("Location"),
                                     f"http://{other}:{port}/policy-blocked.js")
                finally:
                    conn.close()

    def test_explanation_alone_cannot_pass_either_engine(self):
        page = (observe.ROOT / "tools/acceptance/pages/budget.html").read_text(encoding="utf-8")
        script = '<script>document.getElementById("result").textContent = "页面内脚本正常";</script>'
        self.assertEqual(page.count(script), 1)
        disabled = page.replace(script, "")
        self.assertIn(self.budget["marker"], disabled)
        self.assertIn('<p id="result">等待页面内脚本</p>', disabled)

        self.check_fixture("no-budget-script", self.budget, disabled, False)

    def test_wrapped_script_result_must_still_come_from_the_script(self):
        case = next(c for c in observe.cases() if c["id"] == "script")
        path = observe.ROOT / "tools/acceptance/pages/batch2/k5/script-demo.html"
        page = path.read_text(encoding="utf-8")
        self.assertEqual(page.count("width: 480px"), 1)
        narrow = page.replace("width: 480px", "width: 180px")
        append = "document.getElementById('list').appendChild(p);"
        self.assertEqual(narrow.count(append), 1)
        self.assertEqual(narrow.count(case["marker"]), 2)
        self.check_fixture("wrapped", case, narrow, True)
        self.check_fixture("no-append", case, narrow.replace(append, ""), False)
        changed = narrow.replace("p.textContent = 'created", "p.textContent = 'changed")
        self.assertEqual(changed.count(case["marker"]), 1)
        self.check_fixture("different", case, changed, False)

    def check_fixture(self, label, case, page, expected):
        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                if self.path != case["path"]:
                    # The normal fixture rejects these two resources before reading bytes.
                    self.send_response(200)
                    self.send_header("Content-Length", str(10 * 1024 * 1024 + 1))
                    self.end_headers()
                    return
                data = page.encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        observer, runners = observe.drivers()
        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            origin = f"http://127.0.0.1:{server.server_port}"
            thread = Thread(target=server.serve_forever)
            thread.start()
            try:
                for engine, binary in runners.items():
                    with self.subTest(label=label, engine=engine):
                        command = [observer, binary, origin]
                        metrics, status, gaps = observe.measure(
                            command, case, engine, self.output / f"{label}-{engine}.png")
                        self.assertEqual(metrics["engine"], engine)
                        self.assertEqual(metrics["script_errors"], 0)
                        self.assertEqual(metrics["marker"], expected)
                        self.assertEqual((status, gaps), ("ok", []) if expected else
                                         ("degraded", ["missing text"]))
            finally:
                server.shutdown()
                thread.join()

    def test_only_loopback_routes_reach_runner_startup(self):
        observer, _ = observe.drivers()
        image = self.output / "unreachable.png"
        for origin, route, reason in [
            ("https://example.invalid", "/budget.html", "requires a loopback origin"),
            ("http://127.0.0.1:8472", "//example.invalid", "invalid fixture"),
        ]:
            with self.subTest(origin=origin, route=route):
                result = subprocess.run(
                    [observer, "absent-runner", origin, route, "expected", "exact", image],
                    cwd=observe.ROOT, capture_output=True, text=True, timeout=5,
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(reason, result.stderr)
                self.assertFalse(image.exists())

    def test_truncated_screenshot_is_a_failure(self):
        image = self.output / "truncated.png"
        image.write_bytes(b"\x89PNG\r\n\x1a\n")
        source = f"print({json.dumps(self.valid)!r})"
        _, status, gaps = observe.measure([sys.executable, "-c", source], self.budget,
                                         "boa", image)
        self.assertEqual((status, gaps), ("broken", ["invalid screenshot"]))

    def test_timeout_and_absent_screenshot_are_failures(self):
        for source, reason in [("import time; time.sleep(5)", "timeout"),
                               ("print('{}')", "missing screenshot")]:
            _, status, gaps = observe.measure([sys.executable, "-c", source], self.budget,
                                             "boa", self.output / "absent.png", timeout=1)
            self.assertEqual((status, gaps), ("broken", [reason]))

    def test_each_engine_needs_its_own_result(self):
        rows = [dict(engine="boa", id="budget", status="ok", gaps=[], metrics={},
                     regression=False)]
        for incomplete in (rows, rows * 2):
            with self.assertRaisesRegex(SystemExit, "incomplete"):
                observe.finish([self.budget], incomplete, self.output)
        rows.append(dict(rows[0], engine="quickjs-ng", status="degraded",
                         gaps=["missing text"], regression=True))
        with self.assertRaisesRegex(SystemExit, "regressed"):
            observe.finish([self.budget], rows, self.output)
        self.assertEqual(json.loads((self.output / "report.json").read_text()), rows)
        self.assertIn("regression", (self.output / "summary.md").read_text())

    def test_missing_observations_cannot_be_counted_as_success(self):
        metrics = self.valid

        def result(**changes):
            return observe.assess(self.budget, "boa", dict(metrics, **changes))[0]

        self.assertEqual(result(), "ok")
        self.assertEqual(result(script_errors=1), "degraded")
        self.assertEqual(result(engine="quickjs-ng"), "broken")
        self.assertEqual(result(marker="true"), "broken")
        self.assertEqual(result(scroll_areas=-1), "broken")
        self.assertEqual(result(ink_pixels=0), "broken")
        for key in metrics:
            missing = metrics.copy()
            del missing[key]
            self.assertEqual(observe.assess(self.budget, "boa", missing)[0], "broken", key)
        for requirement in ({"images": 1}, {"areas": 1}, {"scroll": True}):
            case = dict(self.budget, **requirement)
            self.assertEqual(observe.assess(case, "boa", metrics)[0], "degraded")
