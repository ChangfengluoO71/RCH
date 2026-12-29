#!/usr/bin/env python3
"""Task-owned fake Quark server + Flutter FFI smoke runner (P2 verification).

Binds only 127.0.0.1:0, uses the fake cookie from the Dart test, never touches
a real provider or the user's RCH data. Injects HTTP 429 on listing requests
after the Dart test drops its control file.
"""
import http.server
import json
import os
import subprocess
import sys
import threading
import urllib.parse

BOOKS = int(os.environ.get("RCH_E2E_QUARK_BOOKS", "30"))
DEFAULT_PAGE_SIZE = int(os.environ.get("RCH_QUARK_PAGE_SIZE", "100"))
INJECT_FILE = ""  # set in main() AFTER the forced isolated TEMP is chosen

state = {"fail_remaining": 0, "file_consumed": False}
lock = threading.Lock()


def make_entries():
    return [
        {"fid": f"fid{i}", "name": f"Book {i:06}.cbz", "size": 100 + i, "updated": 1700000000000 + i}
        for i in range(BOOKS)
    ]


ENTRIES = {"0": make_entries()}


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        return

    def _send_json(self, code, payload, retry_after=None):
        body = json.dumps(payload).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        if retry_after is not None:
            self.send_header("Retry-After", str(retry_after))
        self.end_headers()
        self.wfile.write(body)

    def _handle(self, target):
        parsed = urllib.parse.urlsplit(target)
        path = parsed.path
        query = urllib.parse.parse_qs(parsed.query)
        if path.endswith("/file/sort"):
            with lock:
                if os.path.exists(INJECT_FILE):
                    if not state["file_consumed"]:
                        try:
                            state["fail_remaining"] = max(0, int(open(INJECT_FILE, encoding="utf-8").read().strip() or "0"))
                        except OSError:
                            state["fail_remaining"] = 0
                        state["file_consumed"] = True
                    if state["fail_remaining"] > 0:
                        state["fail_remaining"] -= 1
                        self._send_json(429, {"status": 429, "code": 9999, "message": "forced"}, retry_after=1)
                        return
                else:
                    state["file_consumed"] = False
            pdir = (query.get("pdir_fid") or ["0"])[0]
            page = int((query.get("_page") or ["1"])[0])
            size = int((query.get("_size") or [str(DEFAULT_PAGE_SIZE)])[0] or DEFAULT_PAGE_SIZE)
            entries = ENTRIES.get(pdir, [])
            start = (page - 1) * size
            items = [
                {"fid": e["fid"], "file_name": e["name"], "size": e["size"], "file": True, "updated_at": e["updated"]}
                for e in entries[start:start + size]
            ]
            self._send_json(200, {"status": 200, "code": 0, "data": {"list": items}, "metadata": {"_total": len(entries)}})
            return
        if path.endswith("/config"):
            self._send_json(200, {"status": 200, "code": 0, "data": {}})
            return
        self._send_json(200, {})

    def do_GET(self):
        self._handle(self.path)

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0") or "0")
        if length:
            self.rfile.read(length)
        self._handle(self.path)


def main():
    global INJECT_FILE
    dll = os.environ.get("RCH_RUST_LIB_PATH", r"D:\rch-p2-target\debug\rust_lib_app.dll")
    # Fail-closed isolation: NEVER inherit the user's real APPDATA/TEMP or
    # write to the user's RCH database. Validate every path BEFORE creating
    # any directory, then override unconditionally.
    env = os.environ.copy()
    home = os.environ.get("RCH_P2_ISOLATED_HOME", r"D:\rch-p2-home")
    if not os.path.isabs(home):
        raise SystemExit("RCH_P2_ISOLATED_HOME must be an absolute path")
    isolated = {
        "APPDATA": os.path.join(home, "appdata"),
        "LOCALAPPDATA": os.path.join(home, "localappdata"),
        "TEMP": os.path.join(home, "temp"),
        "TMP": os.path.join(home, "temp"),
    }
    user_profile = os.environ.get("USERPROFILE", "")
    forbidden = [
        os.path.normcase(os.path.join(user_profile, "AppData", "Roaming", "RCH")),
        os.path.normcase(os.path.join(user_profile, "AppData", "Local", "RCH")),
    ]
    for key, value in isolated.items():
        norm = os.path.normcase(os.path.abspath(value))
        if any(norm == f or norm.startswith(f + os.sep) for f in forbidden if f):
            raise SystemExit(f"refusing non-isolated {key}={value}")
    for value in sorted(set(isolated.values())):
        os.makedirs(value, exist_ok=True)
    for key, value in isolated.items():
        env[key] = value
    env["PUB_CACHE"] = env.get("PUB_CACHE") or r"C:\Users\cfl\AppData\Local\Pub\Cache"
    env["RCH_P2_ISOLATED_HOME"] = home
    INJECT_FILE = os.path.join(isolated["TEMP"], "rch_fake_quark_inject_429")
    try:
        os.remove(INJECT_FILE)
    except OSError:
        pass
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    port = server.server_address[1]
    threading.Thread(target=server.serve_forever, daemon=True).start()
    env["RCH_QUARK_API_BASE"] = f"http://127.0.0.1:{port}"
    env["RCH_QUARK_API_INTERVAL_SECS"] = "0"
    env["RCH_QUARK_PAGE_SIZE"] = str(DEFAULT_PAGE_SIZE)
    env["RCH_E2E_QUARK_BOOKS"] = str(BOOKS)
    env["RCH_RUST_LIB_PATH"] = dll
    print(f"[fake-quark] listening on 127.0.0.1:{port} books={BOOKS} dll={dll}", flush=True)
    repo_root = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", ".."))
    if "--all" in sys.argv[1:]:
        cmd = ["flutter.bat", "test", "--no-pub"]
    else:
        cmd = ["flutter.bat", "test", "--no-pub", "test/remote_scan_ffi_smoke_test.dart"]
    try:
        result = subprocess.run(cmd, cwd=os.path.join(repo_root, "app"), env=env, timeout=600)
        code = result.returncode
    except subprocess.TimeoutExpired:
        print("[fake-quark] flutter test timed out", flush=True)
        code = 124
    finally:
        server.shutdown()
        server.server_close()
        try:
            os.remove(INJECT_FILE)
        except OSError:
            pass
    return code


if __name__ == "__main__":
    sys.exit(main())
