"""Run with python -m unittest discover -s ci/tests -v (pwsh and curl required)."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import subprocess
import tempfile
from threading import Thread
import time
import unittest

HELPER = Path(__file__).resolve().parents[1] / "gitea-release.ps1"
TEST_TOKEN = "test-download-token"


@contextmanager
def http_server(callback):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            callback(self)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        task = Thread(target=server.serve_forever, daemon=True)
        task.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}"
        finally:
            server.shutdown()
            task.join()


def respond(request, body, status=200, headers=None):
    request.send_response(status)
    for key, value in (headers or {}).items():
        request.send_header(key, value)
    request.send_header("Content-Length", str(len(body)))
    request.end_headers()
    request.wfile.write(body)


class DownloadAssetTest(unittest.TestCase):
    def invoke(self, responder, external_url=None, expected_size=4, prior=None):
        requests = []

        def api(request):
            requests.append((request.path, request.headers.get("Authorization")))
            if "/releases/tags/" in request.path:
                source = f"http://127.0.0.1:{request.server.server_port}"
                body = {"assets": [{"name": "test.zip", "size": expected_size,
                                    "browser_download_url": external_url or source + "/asset"}]}
                respond(request, json.dumps(body).encode(), headers={"Content-Type": "application/json"})
            else:
                responder(request)

        with tempfile.TemporaryDirectory() as td, http_server(api) as url:
            target = Path(td) / "test.zip"
            if prior is not None:
                target.write_bytes(prior)
            cmd = Path(td) / "fixture.ps1"
            cmd.write_text(
                "param($Helper, $BaseUrl, $OutDir)\n"
                "$ErrorActionPreference = 'Stop'\n"
                f". $Helper -Repo 'Owner/repo' -BaseUrl $BaseUrl -Token '{TEST_TOKEN}'\n"
                "$out = Gitea-DownloadAsset -Tag 'v1' -Name 'test.zip' "
                "-OutDir $OutDir -StallSeconds 2 -MaxSeconds 10\n"
                "Write-Output \"result=$out\"\n",
                encoding="utf-8",
            )
            start = time.monotonic()
            run = subprocess.run(
                ["pwsh", "-NoProfile", "-NonInteractive", "-File", str(cmd), str(HELPER), url, td],
                capture_output=True, text=True, timeout=20,
            )
            self.assertNotIn(TEST_TOKEN, run.stdout + run.stderr)
            self.assertEqual([], list(Path(td).glob("*.part")))
            return run, target.read_bytes() if target.exists() else None, requests, time.monotonic() - start

    def test_success_logs_and_returns_only_path(self):
        run, target, requests, _ = self.invoke(lambda r: respond(r, b"data"))
        self.assertEqual(0, run.returncode, run.stdout + run.stderr)
        self.assertEqual(b"data", target)
        self.assertIn("Downloaded test.zip (bytes=4,", run.stdout)
        self.assertIn("result=", run.stdout)
        self.assertEqual(2, len(requests))
        self.assertEqual(("/asset", "token " + TEST_TOKEN), requests[-1])

    def test_stream_stall_is_bounded_and_preserves_previous_file(self):
        def stall(request):
            request.send_response(200)
            request.send_header("Content-Length", "4")
            request.end_headers()
            request.wfile.write(b"d")
            request.wfile.flush()
            time.sleep(11)

        run, target, requests, elapsed = self.invoke(stall, prior=b"previous")
        self.assertNotEqual(0, run.returncode)
        self.assertIn("curl=28, HTTP/bytes=200 1", run.stderr)
        self.assertLess(elapsed, 8, run.stdout + run.stderr)
        self.assertEqual(b"previous", target)
        self.assertEqual(2, len(requests))

    def test_does_not_fall_back_to_token_in_query(self):
        run, target, requests, _ = self.invoke(lambda r: respond(r, b"", 403))
        self.assertNotEqual(0, run.returncode)
        self.assertIn("HTTP/bytes=403 0", run.stderr)
        self.assertIsNone(target)
        self.assertEqual(("/asset", "token " + TEST_TOKEN), requests[-1])
        self.assertEqual(2, len(requests))

    def test_signed_storage_redirect_does_not_forward_authorization(self):
        received = []

        def storage(request):
            received.append(request.headers.get("Authorization"))
            respond(request, b"data")

        with http_server(storage) as url:
            run, target, _, _ = self.invoke(lambda r: respond(r, b"", 302, {"Location": url + "/object?signature=test-signed-url"}))
        self.assertEqual(0, run.returncode, run.stdout + run.stderr)
        self.assertEqual([None], received)
        self.assertEqual(b"data", target)
        self.assertNotIn("test-signed-url", run.stdout + run.stderr)

    def test_wrong_length_is_not_published(self):
        run, target, _, _ = self.invoke(lambda r: respond(r, b"abc"))
        self.assertNotEqual(0, run.returncode)
        self.assertIsNone(target)
        self.assertIn("Download length mismatch", run.stderr)


if __name__ == "__main__":
    unittest.main()

