#!/usr/bin/env python3
"""Native messaging host for the Alfred Browser extension.

Brave starts this when the extension connects. It listens on
$XDG_RUNTIME_DIR/alfred-browser.sock: linux-hands writes one JSON request per
connection, this passes it to the extension and writes the reply back.
"""
import itertools
import json
import os
import queue
import socket
import struct
import sys
import threading

SOCK = os.path.join(os.environ.get("XDG_RUNTIME_DIR") or "/tmp", "alfred-browser.sock")
REPLY_SECS = 15

out_lock = threading.Lock()
pending: dict[int, queue.Queue] = {}
ids = itertools.count(1)


def to_browser(msg: dict) -> None:
    data = json.dumps(msg).encode()
    with out_lock:
        sys.stdout.buffer.write(struct.pack("=I", len(data)) + data)
        sys.stdout.buffer.flush()


def from_browser() -> None:
    """Route each extension reply to the waiting request; exit when Brave closes."""
    while (head := sys.stdin.buffer.read(4)) and len(head) == 4:
        msg = json.loads(sys.stdin.buffer.read(struct.unpack("=I", head)[0]))
        if (q := pending.get(msg.pop("id", None))) is not None:
            q.put(msg)
    try:
        os.unlink(SOCK)
    except OSError:
        pass
    os._exit(0)


def serve(conn: socket.socket) -> None:
    with conn:
        try:
            req = json.loads(conn.makefile("rb").readline())
            if not isinstance(req, dict):
                raise ValueError("request must be a JSON object")
        except ValueError as e:
            conn.sendall(json.dumps({"error": f"bad request: {e}"}).encode() + b"\n")
            return
        rid = next(ids)
        q: queue.Queue = queue.Queue()
        pending[rid] = q
        try:
            to_browser({**req, "id": rid})
            reply = q.get(timeout=REPLY_SECS)
        except queue.Empty:
            reply = {"error": "the browser did not answer"}
        finally:
            pending.pop(rid, None)
        conn.sendall(json.dumps(reply).encode() + b"\n")


def main() -> None:
    os.umask(0o077)  # the socket is for this user only
    try:
        os.unlink(SOCK)  # a stale socket from a previous Brave session
    except OSError:
        pass
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(SOCK)
    srv.listen()
    threading.Thread(target=from_browser, daemon=True).start()
    while True:
        conn, _ = srv.accept()
        threading.Thread(target=serve, args=(conn,), daemon=True).start()


if __name__ == "__main__":
    main()
