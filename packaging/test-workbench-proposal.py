"""Exercise an ordinary Codex proposal through a staged Fractal host and official dsh.

Windows, Python 3.14+ (or Python 3.11+ with zstandard installed). Pass
--release-root, --codex-exe and --dsh-cmd. --dsh-llm-module can select an
unusual dsh installation. All model replies come from local fixtures.
"""
import argparse
import contextlib
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import threading
import time
import uuid

recovery = runpy.run_path(str(Path(__file__).with_name("test-workbench-recovery.py")))
require = recovery["require"]
wait_for = recovery["wait_for"]
MODULE = "@deepseek-ai/dsh-llm/lib/index.js"


def dsh_fixture(home, module, task_token):
    # Register only a local language-model adapter. The ordinary dsh process still
    # applies its own headless permission and approval policies.
    adapter = """
import {LlmAdapter} from MODULE_URL;
import {createHash} from 'node:crypto';
class Fixture extends LlmAdapter {
  async *stream(options) {
    const received = JSON.stringify(options.messages).includes(TASK_TOKEN);
    const text = received ? 'WORKER_' + createHash('sha256').update(TASK_TOKEN).digest('hex') : 'WRONG_TASK';
    yield {type:'block-start',index:0,blockType:'text'};
    yield {type:'text-delta',index:0,text};
    yield {type:'block-end',index:0,block:{type:'text',text}};
    yield {type:'finish',reason:{kind:'stop'}};
  }
}
export const name='fractal-fixture-llm';
export const inject=['llm'];
export function apply(ctx) {ctx.llm.registerAdapter(['fractal-fixture'], new Fixture());}
"""
    (home / "fixture.mjs").write_text(adapter.replace("MODULE_URL", json.dumps(module.as_uri()))
                                      .replace("TASK_TOKEN", json.dumps(task_token)), encoding="utf-8")
    model = "- id: agent-default-model\n  config:\n    provider: fractal-fixture\n    model: fractal-fixture\n"
    (home / "cordis.patch.yml").write_text(
        model + "- id: session-title\n  disabled: true\n- insert:\n    - id: fixture-llm\n      name: './fixture.mjs'\n",
        encoding="utf-8")
    override = home / "fixture-model.patch.yml"
    override.write_text(model, encoding="utf-8")
    return override


class ResponsesFixture(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        self.send_error(404)

    def do_POST(self):
        payload = self.rfile.read(int(self.headers["Content-Length"]))
        if self.headers.get("Content-Encoding") == "zstd":
            try:
                from compression import zstd
                payload = zstd.decompress(payload)
            except ImportError:
                import zstandard
                payload = zstandard.ZstdDecompressor().decompress(payload)
        request = json.loads(payload)
        inputs = request.get("input", [])
        last = inputs[-1]
        catalog = {}
        def add(tool, namespace=None):
            if tool["type"] == "namespace":
                for child in tool["tools"]:
                    add(child, tool.get("name"))
            else:
                catalog[tool.get("name", tool["type"])] = namespace
        for tool in request.get("tools", []):
            add(tool)
        for item in inputs:
            if item.get("type") in ("additional_tools", "tool_search_output"):
                for tool in item.get("tools", []):
                    add(tool)
        history = json.dumps(inputs)
        state = self.server.trace
        args = {"task": self.server.task, "expected_result": "Return the local checksum."}
        def output(text):
            return {"type":"message", "role":"assistant", "id":"msg_"+uuid.uuid4().hex,
                    "content":[{"type":"output_text","text":text}]}
        def call(name, arguments=None, code=None):
            result = {"call_id":"call_"+uuid.uuid4().hex, "name":name}
            if catalog.get(name):
                result["namespace"] = catalog[name]
            if code is None:
                result.update(type="function_call", arguments=json.dumps(arguments))
            else:
                result.update(type="custom_tool_call", input=code)
            return result
        if self.server.expected in json.dumps(inputs[-4:]):
            state.append("used worker result")
            item = output("Use the worker's verified checksum.")
        elif last.get("type") in ("function_call_output", "custom_tool_call_output"):
            if state[-1:] == ["discovered proposal"] and "mcp__fractal_workbench_proposals__propose" in json.dumps(last):
                state.append("proposed")
                item = call("exec", code="text(await tools.mcp__fractal_workbench_proposals__propose("+json.dumps(args)+"))")
            else:
                state.append("awaited owner")
                item = output("The proposal is ready for the owner.")
        else:
            tool = next((name for name in ("fractal_delegate", "propose", "mcp__fractal_workbench_proposals__propose") if name in catalog), None)
            names = re.findall(r"declare const tools: \{ (\w*(?:fractal_delegate|fractal_workbench_proposals\w*propose))\(", history)
            if tool:
                state.append("proposed")
                item = call(tool, args)
            elif "exec" in catalog and names:
                state.append("proposed")
                item = call("exec", code="text(await tools."+names[-1]+"("+json.dumps(args)+"))")
            elif "exec" in catalog and "fractal_workbench_proposals" in history:
                state.append("discovered proposal")
                item = call("exec", code='text(ALL_TOOLS.filter(x=>x.name.includes("fractal_workbench_proposals")))')
            else:
                state.append("proposal tool unavailable")
                item = output("No proposal tool was declared.")
        rid = "resp_"+uuid.uuid4().hex
        events = [{"type":"response.created","response":{"id":rid}},
                  {"type":"response.output_item.done","item":item},
                  {"type":"response.completed","response":{"id":rid,"usage":{"input_tokens":8,"output_tokens":7,"total_tokens":15}}}]
        stream = "".join("data: "+json.dumps(event)+"\n\n" for event in events).encode()
        self.send_response(200)
        self.send_header("Content-Type","text/event-stream")
        self.send_header("Content-Length",str(len(stream)))
        self.end_headers()
        self.wfile.write(stream)


def run_case(args, mode, module):
    exe = args.release_root / "bin/fractal.exe"
    with recovery["temporary_trial"]() as base, ThreadingHTTPServer(("127.0.0.1",0), ResponsesFixture) as server:
        server.trace = []
        token = "TASK_"+uuid.uuid4().hex
        server.task = "Inspect the test project and report "+token
        server.expected = "WORKER_"+hashlib.sha256(token.encode()).hexdigest()
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        project, home, codex, dsh = [base / name for name in ("project","Workbench","codex","dsh")]
        for path in (project,home,codex,dsh):
            path.mkdir()
        patch = dsh_fixture(dsh, module, token)
        (codex/"config.toml").write_text(
            'model_provider="fixture"\n[model_providers.fixture]\nname="fixture"\n'
            f'base_url="http://127.0.0.1:{server.server_port}/v1"\nwire_api="responses"\n'
            'supports_websockets=false\nrequires_openai_auth=false\n', encoding="utf-8")
        keep = {"PATH","SYSTEMROOT","WINDIR","COMSPEC","PATHEXT","OS","SYSTEMDRIVE","PROGRAMFILES",
                "PROGRAMFILES(X86)","PROGRAMDATA","PROCESSOR_ARCHITECTURE","NUMBER_OF_PROCESSORS"}
        env = {k:v for k,v in os.environ.items() if k.upper() in keep}
        for key in ("USERPROFILE","HOME","APPDATA","LOCALAPPDATA","TEMP","TMP"):
            private = base/key
            private.mkdir()
            env[key] = str(private)
        env.update(CODEX_HOME=str(codex), CODEX_SQLITE_HOME=str(codex), FRACTAL_CODEX_HOME=str(codex),
                   FRACTAL_CODEX_EXE=str(args.codex_exe), FRACTAL_DSH_HOME=str(dsh), DSH_HOME=str(dsh),
                   DSH_AGENTS_HOME=str(dsh/"agents"), FRACTAL_DSH_CMD=str(args.dsh_cmd), DSH_NO_UPDATE="1",
                   FRACTAL_DSH_NATIVE_PATCH=str(patch), FRACTAL_RESOURCE_DIR=str(args.release_root/"resources"),
                   NO_PROXY="localhost,127.0.0.1", HTTP_PROXY="http://127.0.0.1:1", HTTPS_PROXY="http://127.0.0.1:1")
        proc = None
        def cli(*command, allow_error=False):
            result = subprocess.run([exe,*map(str,command)], cwd=project, env=env, capture_output=True,
                                    timeout=70, creationflags=subprocess.CREATE_NO_WINDOW)
            if result.returncode and not allow_error:
                raise RuntimeError(command[0]+" failed: "+result.stderr.decode(errors="replace")[:200])
            return result
        def op(name, payload, session=None, allow_error=False):
            target = {"session_id":session} if session else None
            result = cli("command","--home",home,"--op",name,"--target-json",json.dumps(target),
                         "--payload-json",json.dumps(payload),allow_error=allow_error)
            return json.loads(result.stdout) if result.stdout else {"outcome":"rejected"}
        def snapshot():
            return json.loads(cli("status","--home",home,"--json").stdout)
        def session(state, identifier):
            return next(row for project in state["projects"] for row in project["sessions"] if row["id"] == identifier)
        def start():
            nonlocal proc
            proc = subprocess.Popen([exe,"host","--home",home,"--codex-home",codex,"--cwd",project], cwd=project,env=env,
                                    stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,creationflags=subprocess.CREATE_NO_WINDOW)
            wait_for(lambda:b"HOST live" in cli("status","--home",home,allow_error=True).stdout,"host startup")
        def stop():
            if proc and proc.poll() is None:
                try:
                    wait_for(lambda: not any(row.get("scope_hold_reason") for row in snapshot().get("runtime",{}).values()),"actors to release scope",15)
                    cli("shutdown","--home",home)
                    proc.wait(timeout=12)
                finally:
                    if proc.poll() is None:
                        proc.terminate()
                        proc.wait()
        try:
            start()
            project_id = op("project.ensure",{"path":str(project)})["result"]["project_id"]
            primary,neighbor = [op("session.create",{"project_id":project_id,"provider":"codex"})["result"]["session_id"] for _ in range(2)]
            old_id = None
            if mode == "resume":
                stop()
                old_id = recovery["seed_native"](args.codex_exe,project,env)
                statefile = home/"state/state.json"
                state = json.loads(statefile.read_bytes())
                session(state,primary).update(native_session_id=old_id,native_binding_provisional=False)
                statefile.write_text(json.dumps(state),encoding="utf-8")
                start()
            op("session.prepare",{},primary)
            wait_for(lambda:primary in snapshot()["connected_sessions"],"native session")
            row = snapshot()
            model = row["catalogs"][primary]["models"][0]
            options = ["--model",model["id"]]
            if model.get("efforts"):
                options.extend(["--effort",model["efforts"][0]["id"]])
            cli("chat","send","--home",home,"--session",primary,"--project",project,"--provider","codex",
                *options,"--text","Propose the test task for the owner.","--wait-secs","55")
            before = snapshot()["state"]
            offer = session(before,primary).get("delegation_proposal")
            require(offer and offer["status"]=="pending" and not before["works"],"proposal did not remain pending without a grant")
            if old_id:
                require(offer["native_thread_id"]==old_id,"resumed proposal changed the original native address")
            action = {"proposal_id":offer["id"],"decision":"issue"}
            require(op("work.proposal.decide",action,neighbor,True)["outcome"]=="rejected","neighbor accepted another thread's proposal")
            wait_for(lambda:not snapshot()["runtime"][primary].get("scope_hold_reason"),"primary to release writable scope")
            issued = op("work.proposal.decide",action,primary)
            repeated = op("work.proposal.decide",action,primary)
            require(issued["outcome"]=="accepted" and repeated["result"]["grant_id"]==issued["result"]["grant_id"],"duplicate grant")
            def finished():
                state = snapshot()["state"]
                require(len(state["works"])==1,"unexpected work count")
                work = state["works"][0]
                if work.get("terminal_status")!="return_completed":
                    return None
                return state,work
            state,work = wait_for(finished,"dsh result and confirmed primary continuation",100)
            require(work["result_status"]=="useful" and work["worker_provider"]=="dsh"
                    and work["delivery_state"]=="continued" and work["continuation_state"]=="completed","dsh result did not complete")
            require(work["native_thread_id"]==offer["native_thread_id"]==session(state,primary)["native_session_id"],"wrong destination")
            require(server.trace.count("used worker result")==1 and server.trace.count("proposed")==1,"result count or parent action differs")
            require(not session(state,neighbor)["messages"],"neighbor received the result")
            return {"input":mode,"recorded_before_issue":True,"duplicate_same_grant":True,"worker_result":"useful",
                    "same_native_receiver":True,"changed_parent_response_count":1}
        finally:
            try:
                stop()
            finally:
                server.shutdown()
                thread.join()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("release-root","codex-exe","dsh-cmd"):
        parser.add_argument("--"+name,type=Path,required=True)
    parser.add_argument("--dsh-llm-module",type=Path)
    parser.add_argument("--expected-manifest-sha256")
    parser.add_argument("--mode",choices=("both","fresh","resume"),default="both")
    args = parser.parse_args()
    args.release_root,args.codex_exe,args.dsh_cmd = args.release_root.resolve(),args.codex_exe.resolve(),args.dsh_cmd.resolve()
    require(os.name=="nt" and args.codex_exe.is_file() and args.dsh_cmd.is_file(),"Windows with native Codex and official dsh is required")
    candidates = [args.dsh_cmd.parent.parent/MODULE, args.dsh_cmd.parent/"node_modules"/MODULE,
                  args.dsh_cmd.parent/"node_modules/@deepseek-ai/dsh/node_modules"/MODULE]
    module = args.dsh_llm_module.resolve() if args.dsh_llm_module else next((p for p in candidates if p.is_file()),None)
    require(module and module.is_file(),"pass --dsh-llm-module with the matching @deepseek-ai/dsh-llm/lib/index.js")
    manifest = recovery["verify_release"](args.release_root,args.expected_manifest_sha256)
    modes = ("fresh","resume") if args.mode=="both" else (args.mode,)
    cases = [run_case(args,mode,module) for mode in modes]
    print(json.dumps({"ok":True,"manifest_sha256":manifest,"host_sha256":recovery["digest"](args.release_root/"bin/fractal.exe"),"cases":cases}))


if __name__=="__main__":
    main()
