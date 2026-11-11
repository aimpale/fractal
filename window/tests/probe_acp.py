"""Read-only ACP handshake probe for installed Grok/dsh CLIs.

Usage: python tests/probe_acp.py grok|dsh
It initializes, opens one isolated session, prints capabilities/configOptions,
closes the session, and never sends a prompt.
"""
import json
import os
import queue
import subprocess
import sys
import tempfile
import threading
import time


def start(kind):
    if kind == "grok":
        argv = [r"C:\Users\admin\.grok\bin\grok.exe", "agent", "--no-leader", "stdio"]
        env = os.environ.copy()
    elif kind == "dsh":
        argv = [
            "cmd.exe",
            "/c",
            r"C:\Users\admin\AppData\Local\Programs\DeepSeek Harness\resources\runtime\cli\bin\dsh.cmd",
            "--profile",
            "acp",
        ]
        env = os.environ.copy()
        env.setdefault("DSH_HOME", r"C:\dsdev")
    else:
        raise SystemExit("kind must be grok or dsh")
    cwd = tempfile.mkdtemp(prefix=f"fractal-{kind}-handshake-")
    p = subprocess.Popen(
        argv,
        cwd=cwd,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
        bufsize=1,
    )
    lines = queue.Queue()
    errors = []

    def pump():
        for line in p.stdout:
            lines.put(line)
        lines.put(None)

    def errpump():
        for line in p.stderr:
            errors.append(line.rstrip())

    threading.Thread(target=pump, daemon=True).start()
    threading.Thread(target=errpump, daemon=True).start()
    return p, cwd, lines, errors


def send(p, obj):
    p.stdin.write(json.dumps(obj) + "\n")
    p.stdin.flush()


def read_until(lines, wanted, timeout=45):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            line = lines.get(timeout=0.5)
        except queue.Empty:
            continue
        if line is None:
            return None
        obj = json.loads(line)
        if obj.get("id") == wanted:
            return obj
    return None


def close(p):
    try:
        p.stdin.close()
    except Exception:
        pass
    try:
        p.wait(timeout=5)
    except subprocess.TimeoutExpired:
        p.terminate()
        try:
            p.wait(timeout=5)
        except subprocess.TimeoutExpired:
            p.kill()


def main(kind):
    p, cwd, lines, errors = start(kind)
    try:
        send(
            p,
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "fs": {"readTextFile": False, "writeTextFile": False},
                        "terminal": False,
                    },
                    "clientInfo": {"name": "fractal-window-probe", "version": "0"},
                },
            },
        )
        init = read_until(lines, 1)
        print(json.dumps({"initialize": init}, ensure_ascii=False))
        if not init or "result" not in init:
            return 1
        send(
            p,
            {
                "jsonrpc": "2.0",
                "id": 2,
                "method": "session/new",
                "params": {"cwd": cwd, "mcpServers": []},
            },
        )
        new = read_until(lines, 2)
        print(json.dumps({"session_new": new}, ensure_ascii=False))
        if not new or "result" not in new:
            return 2
        sid = new["result"].get("sessionId")
        send(
            p,
            {
                "jsonrpc": "2.0",
                "id": 3,
                "method": "session/close",
                "params": {"sessionId": sid},
            },
        )
        print(json.dumps({"session_close": read_until(lines, 3, 20)}, ensure_ascii=False))
        return 0
    finally:
        close(p)
        if errors:
            print("stderr_tail:", "\n".join(errors[-5:]), file=sys.stderr)


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1]))
