"""Loopback HTTP fixture for download-navigation.ps1 (Python standard library)."""

from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import re
import sys
from threading import Lock
from time import sleep


FILENAME = "navigation-download.bin"
LENGTH = 12 * 1024 * 1024
# Each 4 KiB block differs, so an incorrect offset or segment order changes the hash.
PAYLOAD = b"".join(sha256(str(i).encode()).digest() * 128 for i in range(LENGTH // 4096))
DOWNLOAD_PATH = "/" + FILENAME
PAGES = {
    "/first": '<a href="/second">Visit second fixture page</a>',
    "/second": (f'<a href="{DOWNLOAD_PATH}">Download fixture file</a>'
                '<button id="blob" type="button">Download local blob</button>'
                '<script>document.querySelector("#blob").onclick=()=>{'
                'const a=document.createElement("a");'
                'a.href=URL.createObjectURL(new Blob(["Light Browser native blob fixture\\n"],{type:"text/plain"}));'
                'a.download="blob-download.txt";document.body.append(a);a.click();a.remove();};</script>'),
}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_HEAD(self):
        self.serve(head=True)

    def do_GET(self):
        self.serve(head=False)

    def serve(self, head):
        if self.path in PAGES:
            body = ('<!doctype html><meta charset="utf-8">'
                    f'<title>Navigation fixture {self.path[1:]}</title>'
                    + PAGES[self.path]).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if not head:
                self.wfile.write(body)
            return
        if self.path != DOWNLOAD_PATH:
            self.send_error(404)
            return

        start, end = 0, LENGTH - 1
        range_header = self.headers.get("Range")
        if range_header is not None:
            match = re.fullmatch(r"bytes=(\d+)-(\d*)", range_header)
            if match:
                start = int(match[1])
                end = min(end, int(match[2])) if match[2] else end
            if not match or start > end:
                self.send_response(416)
                self.send_header("Content-Range", f"bytes */{LENGTH}")
                self.send_header("Content-Length", "0")
                self.end_headers()
                return

        self.send_response(206 if range_header is not None else 200)
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Disposition", f'attachment; filename="{FILENAME}"')
        self.send_header("Content-Length", str(end - start + 1))
        self.send_header("ETag", '"fixture-v1"')
        self.send_header("Cache-Control", "no-store")
        if range_header is not None:
            self.send_header("Content-Range", f"bytes {start}-{end}/{LENGTH}")
        self.end_headers()
        if head:
            return

        try:
            for offset in range(start, end + 1, 64 * 1024):
                self.wfile.write(PAYLOAD[offset:min(offset + 64 * 1024, end + 1)])
                # Let WebView2 hand off the initial download before it finishes.
                if range_header is None:
                    sleep(0.01)
        except (ConnectionError, TimeoutError):
            return
        if range_header is not None:
            # Only count requests for which the complete range body was served.
            with self.server.log_lock, self.server.range_log.open("a", encoding="ascii") as log:
                print(json.dumps({"start": start, "end": end}), file=log)


def main(run_dir):
    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        server.log_lock = Lock()
        server.range_log = run_dir / "ranges.jsonl"
        metadata = run_dir / "ready.json"
        pending = metadata.with_suffix(".tmp")
        pending.write_text(json.dumps({
            "port": server.server_port,
            "name": FILENAME,
            "length": LENGTH,
            "sha256": sha256(PAYLOAD).hexdigest(),
        }), encoding="ascii")
        pending.replace(metadata)
        server.serve_forever()


if __name__ == "__main__":
    main(Path(sys.argv[1]))
