"""Verify an installed or staged Fractal release against an isolated native Codex.

Run on Windows: python packaging/test-workbench-recovery.py --release-root DIR
--codex-exe PATH [--expected-manifest-sha256 HEX]. Prints one JSON receipt.
No model service, personal history, authentication or external package is needed.
"""
from __future__ import annotations

import argparse
import contextlib
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import uuid


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


@contextlib.contextmanager
def temporary_trial():
    root = Path(tempfile.gettempdir()).resolve()
    directory = Path(tempfile.mkdtemp(prefix="fr-rc-", dir=root)).resolve()
    try:
        yield directory
    finally:
        require(directory.parent == root and directory.name.startswith("fr-rc-"), "unsafe test cleanup target")
        # A Codex helper may briefly retain a directory handle after its server exits.
        for retry in range(25):
            try:
                shutil.rmtree(directory)
                break
            except FileNotFoundError:
                break
            except PermissionError:
                if retry == 24:
                    raise
                time.sleep(0.2)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify_release(root, expected):
    manifest = root / "release.json"
    manifest_hash = digest(manifest)
    if expected:
        require(manifest_hash == expected.lower(), "manifest does not match the requested SHA-256")
    document = json.loads(manifest.read_bytes())
    for item in document["artifacts"] + document["runtime_resources"]:
        path = (root / item["path"]).resolve()
        require(path.is_relative_to(root) and path.stat().st_size == item["bytes"], "release file missing or out of bounds")
        require(digest(path) == item["sha256"], "release integrity check failed for " + item["path"])
    verifier = root / "bin/fractal-release.exe"
    result = subprocess.run([verifier, "verify", "--manifest", manifest, "--json"],
                            check=True, capture_output=True, timeout=30)
    verified = json.loads(result.stdout)
    require(verified["ok"] and verified["source"] == document["source"], "official release verification failed")
    for role, name in (("host_cli", "fractal.exe"), ("window_client", "fractal-window.exe")):
        reported = [Path(row["path"].removeprefix("\\\\?\\")).resolve()
                    for row in verified["artifacts"] if row["role"] == role]
        require(reported == [root / "bin" / name], role + " is not the selected release executable")
    return manifest_hash


def wait_for(read, label, timeout=35):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            result = read()
            if result:
                return result
        except (OSError, ValueError):
            pass
        time.sleep(0.15)
    raise RuntimeError("timed out waiting for " + label)


class Native:
    def __init__(self, exe, project, env):
        self.process = subprocess.Popen([exe, "app-server", "--listen", "stdio://"], cwd=project, env=env,
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                        creationflags=subprocess.CREATE_NO_WINDOW)
        self.replies = queue.Queue()
        self.next_id = 0

        def collect():
            for line in self.process.stdout:
                try:
                    self.replies.put(json.loads(line))
                except ValueError:
                    pass

        self.reader = threading.Thread(target=collect, daemon=True)
        self.reader.start()

    def send(self, value):
        self.process.stdin.write(json.dumps(value).encode() + b"\n")
        self.process.stdin.flush()

    def rpc(self, method, params):
        self.next_id += 1
        self.send({"id": self.next_id, "method": method, "params": params})

        def matching():
            if self.process.poll() is not None:
                raise RuntimeError("native process exited during " + method)
            try:
                reply = self.replies.get(timeout=0.15)
            except queue.Empty:
                return None
            if reply.get("id") != self.next_id:
                return None
            require("result" in reply, method + " failed: " + str(reply.get("error", {}).get("code")))
            return reply

        return wait_for(matching, method)["result"]

    def close(self):
        self.process.stdin.close()
        try:
            self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()
        self.reader.join(timeout=2)


class NoModels(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        self.send_error(404)

    def do_POST(self):
        self.server.requests.append(self.path)
        self.send_error(503, "This test permits no model request")


def seed_native(exe, project, env):
    native = Native(exe, project, env)
    try:
        native.rpc("initialize", {"clientInfo": {"name": "fractal_recovery_qa", "version": "1"},
                                  "capabilities": {"experimentalApi": True}})
        native.send({"method": "initialized"})
        thread = native.rpc("thread/start", {"cwd": str(project), "sandbox": "read-only", "approvalPolicy": "never"})
        thread_id = thread["thread"]["id"]
        # The official offline RPC materializes an address past a server restart.
        native.rpc("thread/inject_items", {"threadId": thread_id, "items": [
            {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "Synthetic recovery fixture."}]}
        ]})
        return thread_id
    finally:
        native.close()


def run(root, codex, expected):
    manifest = verify_release(root, expected)
    host = root / "bin/fractal.exe"
    # Windows path rules for the product's local IPC are part of this test.
    require(os.name == "nt" and codex.is_file(), "this release smoke needs Windows and a native codex.exe")
    with temporary_trial() as directory, \
            ThreadingHTTPServer(("127.0.0.1", 0), NoModels) as guard:
        sandbox = Path(directory).resolve()
        project, home, profile = (sandbox / name for name in ("project", "workbench", "codex"))
        for path in (project, home, profile):
            path.mkdir()
        guard.requests = []
        server_thread = threading.Thread(target=guard.serve_forever, daemon=True)
        server_thread.start()
        keep = {"PATH", "SYSTEMROOT", "WINDIR", "PATHEXT", "COMSPEC", "PROCESSOR_ARCHITECTURE",
                "NUMBER_OF_PROCESSORS", "PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMDATA", "SYSTEMDRIVE", "OS"}
        env = {key: value for key, value in os.environ.items() if key.upper() in keep}
        for key in ("USERPROFILE", "HOME", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP"):
            private = sandbox / key
            private.mkdir()
            env[key] = str(private)
        env.update(CODEX_HOME=str(profile), CODEX_SQLITE_HOME=str(profile), FRACTAL_CODEX_HOME=str(profile),
                   FRACTAL_CODEX_EXE=str(codex), FRACTAL_DSH_CMD=str(sandbox / "absent-dsh.cmd"),
                   FRACTAL_GROK_EXE=str(sandbox / "absent-grok.exe"), NO_PROXY="localhost,127.0.0.1",
                   HTTP_PROXY="http://127.0.0.1:1", HTTPS_PROXY="http://127.0.0.1:1")
        (profile / "config.toml").write_text(
            'model_provider="fixture"\nmodel="fixture"\n[model_providers.fixture]\nname="fixture"\n'
            f'base_url="http://127.0.0.1:{guard.server_port}/v1"\nwire_api="responses"\n'
            'supports_websockets=false\nrequires_openai_auth=false\n', encoding="utf-8")
        process = None

        def cli(*args):
            command = [host, *map(str, args)]
            call = subprocess.run(command, cwd=project, env=env, capture_output=True, timeout=25,
                                  creationflags=subprocess.CREATE_NO_WINDOW)
            require(call.returncode == 0, str(args[0]) + " failed: " + call.stderr.decode(errors="replace")[:200])
            return call.stdout

        def start():
            nonlocal process
            process = subprocess.Popen([host, "host", "--home", home, "--codex-home", profile, "--cwd", project],
                                       cwd=project, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                       creationflags=subprocess.CREATE_NO_WINDOW)
            def ready():
                require(process.poll() is None, "test host exited during startup")
                try:
                    return b"HOST live" in cli("status", "--home", home)
                except RuntimeError:
                    return False
            wait_for(ready, "test host")

        def stop():
            if process and process.poll() is None:
                try:
                    cli("shutdown", "--home", home)
                    process.wait(timeout=12)
                finally:
                    if process.poll() is None:
                        process.terminate()
                        process.wait()

        def command(operation, payload, session=None):
            target = {"session_id": session} if session else None
            reply = json.loads(cli("command", "--home", home, "--op", operation, "--target-json", json.dumps(target),
                                   "--payload-json", json.dumps(payload)))
            require(reply["outcome"] == "accepted", operation + " was rejected")
            return reply["result"]

        def snapshot():
            return json.loads(cli("status", "--home", home, "--json"))

        def tab(state, identifier):
            return next(s for p in state["projects"] for s in p["sessions"] if s["id"] == identifier)

        try:
            saved_id = seed_native(codex, project, env)
            missing_id = str(uuid.uuid4())
            start()
            project_id = command("project.ensure", {"path": str(project)})["project_id"]
            saved, missing = [command("session.create", {"project_id": project_id, "provider": "codex"})["session_id"]
                              for _ in range(2)]
            stop()
            state_file = home / "state/state.json"
            state = json.loads(state_file.read_bytes())
            for logical, native in ((saved, saved_id), (missing, missing_id)):
                tab(state, logical).update(native_session_id=native, native_binding_provisional=False,
                                           recovery_state="unknown", draft="Synthetic unsent edit")
            state_file.write_text(json.dumps(state), encoding="utf-8")
            start()
            command("session.prepare", {}, saved)
            wait_for(lambda: saved in snapshot()["connected_sessions"], "saved native thread")
            require(tab(snapshot()["state"], saved)["native_session_id"] == saved_id, "saved thread was replaced")

            command("session.prepare", {}, missing)
            wait_for(lambda: tab(snapshot()["state"], missing).get("context_lost_reason") == "codex_rollout_missing",
                     "specific absent-rollout result")
            refused = tab(snapshot()["state"], missing)
            require(refused["native_session_id"] == missing_id and refused["draft"] == "Synthetic unsent edit"
                    and refused["recovery_state"] == "unknown", "failure changed the existing state")
            require(command("session.prepare", {}, missing).get("sent") is False, "passive check retried")
            result = command("session.restart_native", {"expected_native_id": missing_id, "confirm_new_context": True}, missing)
            require(result.get("sent") is False, "restart reported an input")
            wait_for(lambda: tab(snapshot()["state"], missing).get("native_session_id") not in (None, missing_id),
                     "explicit new native binding")
            after = tab(snapshot()["state"], missing)
            require(after["id"] == missing and missing_id in after["native_thread_history"], "origin lineage lost")
            require(after["draft"] == "Synthetic unsent edit" and after["recovery_state"] == "unknown", "draft/outcome changed")
            require(not after.get("in_flight") and not any(m["role"] == "you" for m in after["messages"]),
                    "unexpected model turn recorded")
            require(not guard.requests, "model endpoint was called")
        finally:
            try:
                stop()
            finally:
                guard.shutdown()
                server_thread.join()
        require(not guard.requests, "model endpoint was called during shutdown")
    return {"ok": True, "manifest_sha256": manifest, "host_sha256": digest(host),
            "saved_thread_resumed": True, "missing_address_preserved": True,
            "explicit_same_tab_restart": True, "draft_and_unknown_preserved": True, "model_requests": 0}


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--release-root", type=Path, required=True)
    cli.add_argument("--codex-exe", type=Path, required=True)
    cli.add_argument("--expected-manifest-sha256")
    args = cli.parse_args()
    print(json.dumps(run(args.release_root.resolve(), args.codex_exe.resolve(), args.expected_manifest_sha256)))
