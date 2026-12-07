#!/usr/bin/env python3
"""Which message format does `codex app-server proxy` answer on this computer?

Test helper for auto-resume (not part of the app). Runs on Windows, macOS and Linux
with plain Python 3.8+ and no extra packages; see TESTING-WINDOWS.md, step 5.

It opens `codex app-server proxy` twice and sends only the protocol's `initialize`
handshake (no session, no turn, no model usage), once in each format:

  1. JSON lines: one JSON-RPC message per line, as a plain `codex app-server` child uses.
  2. WebSocket: an HTTP Upgrade request, then one JSON-RPC message per WebSocket text
     frame (the documented "Unix socket" transport of the app-server).

It prints what came back for each and a one-line summary to send back. It reads no
Codex files and no credentials.

Usage (with Codex Desktop open):
  python proxy_format_probe.py
  python proxy_format_probe.py --codex "C:\\path\\to\\codex.exe"   # if `codex` is not on PATH
  python proxy_format_probe.py --websocket-first   # same checks in the other order
"""
import argparse
import base64
import json
import os
import queue
import struct
import subprocess
import sys
import threading
import time

WAIT = 15  # seconds to wait for each answer (--wait)
INIT = {"jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"clientInfo": {"name": "auto-resume-format-probe", "version": "0"}}}


def start_proxy(codex):
    flags = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
    return subprocess.Popen([codex, "app-server", "proxy"], stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            bufsize=0, creationflags=flags)


def reader(stream, q):
    """Raw bytes from a pipe into a queue (threads: select() doesn't work on Windows pipes)."""
    while True:
        try:
            chunk = stream.read(65536)  # unbuffered pipe: whatever has arrived
        except (OSError, ValueError):
            break
        if not chunk:
            break
        q.put(chunk)
    q.put(None)


def collect(q, seconds, until=None):
    """Bytes that arrive within `seconds` (stops early once `until(buffer)` is true)."""
    buf, end = b"", time.time() + seconds
    while time.time() < end:
        try:
            chunk = q.get(timeout=max(0.05, end - time.time()))
        except queue.Empty:
            break
        if chunk is None:
            return buf, True
        buf += chunk
        if until and until(buf):
            break
    return buf, False


def ws_frame(text):
    data, mask = text.encode(), os.urandom(4)
    n = len(data)
    head = bytes([0x81]) + (bytes([0x80 | n]) if n < 126 else bytes([0x80 | 126]) + struct.pack(">H", n))
    return head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data))


def ws_text(buf):
    """The first text frame's payload, if complete."""
    if len(buf) < 2:
        return None
    n, i = buf[1] & 0x7F, 2
    if n == 126:
        if len(buf) < 4:
            return None
        n, i = struct.unpack(">H", buf[2:4])[0], 4
    elif n == 127:
        if len(buf) < 10:
            return None
        n, i = struct.unpack(">Q", buf[2:10])[0], 10
    return buf[i:i + n].decode(errors="replace") if len(buf) >= i + n else None


def try_jsonl(codex):
    p = start_proxy(codex)
    out, err = queue.Queue(), queue.Queue()
    threading.Thread(target=reader, args=(p.stdout, out), daemon=True).start()
    threading.Thread(target=reader, args=(p.stderr, err), daemon=True).start()
    try:
        p.stdin.write((json.dumps(INIT) + "\n").encode())
        p.stdin.flush()
    except OSError:
        pass
    got, closed = collect(out, WAIT, until=lambda b: b"\n" in b)
    p.kill()
    errtext, _ = collect(err, 0.5)
    ok = b'"result"' in got and b'"id":1' in got.replace(b" ", b"")
    return ok, got, closed, errtext


def try_websocket(codex):
    p = start_proxy(codex)
    out, err = queue.Queue(), queue.Queue()
    threading.Thread(target=reader, args=(p.stdout, out), daemon=True).start()
    threading.Thread(target=reader, args=(p.stderr, err), daemon=True).start()
    key = base64.b64encode(os.urandom(16)).decode()
    upgrade = (f"GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
               f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n").encode()
    head, answer, closed = b"", None, False
    try:
        p.stdin.write(upgrade)
        p.stdin.flush()
        head, closed = collect(out, WAIT, until=lambda b: b"\r\n\r\n" in b)
        if head.startswith(b"HTTP/1.1 101"):
            rest = head.split(b"\r\n\r\n", 1)[1]
            p.stdin.write(ws_frame(json.dumps(INIT)))
            p.stdin.flush()
            more, closed = collect(out, WAIT, until=lambda b: ws_text(rest + b) is not None)
            answer = ws_text(rest + more)
    except OSError:
        pass
    p.kill()
    errtext, _ = collect(err, 0.5)
    ok = answer is not None and '"result"' in answer
    return ok, head, answer, closed, errtext


def show(label, raw):
    text = raw.decode(errors="replace") if isinstance(raw, bytes) else (raw or "")
    text = text.strip().replace(os.path.expanduser("~"), "~")
    print(f"  {label}: {text[:300] if text else '(nothing)'}")


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--codex", default="codex", help="path to codex(.exe), if not on PATH")
    ap.add_argument("--wait", type=int, default=WAIT, help="seconds to wait for each answer")
    ap.add_argument("--websocket-first", action="store_true",
                    help="try WebSocket before JSON lines (rules out a slow first connection)")
    args = ap.parse_args()
    globals()["WAIT"] = args.wait
    try:
        ver = subprocess.run([args.codex, "--version"], capture_output=True, text=True, timeout=20).stdout.strip()
    except (OSError, subprocess.TimeoutExpired) as e:
        sys.exit(f"Can't run codex ({e}). Pass its full path with --codex.")
    print(f"{ver} on {sys.platform}\n")

    def jsonl_check(n):
        print(f"{n}. JSON lines")
        started = time.time()
        ok, got, closed, err = try_jsonl(args.codex)
        show("answer", got)
        if closed and not got:
            print("  (the proxy exited without answering)")
        show("proxy stderr", err)
        print(f"  took {time.time() - started:.1f} s")
        return ok

    def ws_check(n):
        print(f"{n}. WebSocket")
        started = time.time()
        ok, head, answer, closed, err = try_websocket(args.codex)
        show("upgrade reply", head.split(b"\r\n", 1)[0] if head else b"")
        show("initialize answer", answer)
        if closed and not head:
            print("  (the proxy exited without answering)")
        show("proxy stderr", err)
        print(f"  took {time.time() - started:.1f} s")
        return ok

    if args.websocket_first:
        w_ok = ws_check(1)
        print()
        j_ok = jsonl_check(2)
    else:
        j_ok = jsonl_check(1)
        print()
        w_ok = ws_check(2)

    verdict = ("JSON lines" if j_ok and not w_ok else "WebSocket" if w_ok and not j_ok
               else "both" if j_ok and w_ok else "neither (is Codex Desktop open?)")
    print(f"\nSUMMARY: {ver} | {sys.platform} | JSON lines: {'answered' if j_ok else 'no answer'}"
          f" | WebSocket: {'answered' if w_ok else 'no answer'} | proxy speaks: {verdict}"
          f" | order: {'WebSocket first' if args.websocket_first else 'JSON first'}, wait {WAIT} s")


if __name__ == "__main__":
    main()
