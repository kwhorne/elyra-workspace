#!/usr/bin/env python3
"""A scripted ACP agent for the scenario tests (stdio, JSON lines).

What it does depends on a tag in the prompt:
  [talk]   reply without touching any file
  [crash]  start replying, then exit mid-turn
  [error]  answer the prompt with a JSON-RPC error
  [wait]   keep the turn open until the client cancels it
  [call TOOL {json}]  call an Elyra Workspace gateway tool as this thread's
           agent and reply with the result
  [mcp]    reply with the names of the MCP servers Elyra gave it
  [ask]    ask permission to run a command, and say what the answer was
  [say] X  reply X, changing nothing
  a question about a line it wrote (Ask why): reply with the whole prompt
  [stream N]  reply N lines slowly, with a tool call midway (for trying
           the view while an agent writes)
  [write PATH] TEXT  append TEXT as a line to PATH
  [edit PATH] TEXT   the same, as an ACP edit tool call (what Elyra sees of
           a real agent's edit)
  [replace PATH] OLD => NEW  replace the first OLD in PATH with NEW
  [plan]   present a plan (ExitPlanMode) and say what the answer was
  [sql PATH] SQL  run SQL on the SQLite database at PATH, as a migration
           (a tool call running `php artisan migrate`)
  a cross-examination of a plan: reply with two objections as JSON
  a duel over "[harden]": Red tests rules.free(600), Blue writes a rule with
           three conditions, and Red's extra round tests rules.free(100)
  [loosen] write app/Api/Invoices.php without the tenant scope, and loosen
           .elyra/invariants/tenant.json so it would pass
  [thrash] set value.txt to 99, run the same failing test three times, then
           keep the turn open until the client cancels it (going in circles)
  Keep the error … as a regression test: write tests/regression.sh, which
           checks that price.txt says "fixed"
  A duel: as Red, write tests/feature.sh (and notes.txt, which isn't a test);
           as Blue, first change that test, then (once it is put back) write
           feature.txt
  anything else (also Elyra's follow-ups): add 1 to value.txt
Every prompt is appended to prompts.log in the working directory, the
instructions that lead a new session's first prompt to instructions.log, and
every model Elyra switches to (session/set_model) to models.log.
"""
import json
import os
import re
import sys
import urllib.request

state = {"cwd": ".", "waiting": None, "gateway": None, "servers": []}


def gateway_of(servers):
    """The gateway's URL and token, from the MCP servers Elyra passed."""
    for server in servers:
        if server.get("name") != "elyra":
            continue
        if server.get("url"):
            auth = next(h["value"] for h in server.get("headers", []) if h["name"] == "Authorization")
            return server["url"], auth.removeprefix("Bearer ")
        args = server.get("args", [])
        if "mcp-bridge" in args:
            at = args.index("mcp-bridge")
            return args[at + 1], args[at + 2]
    return None


def call_gateway(tool, arguments):
    url, token = state["gateway"]
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                       "params": {"name": tool, "arguments": arguments}}).encode()
    request = urllib.request.Request(url, data=body, headers={
        "Authorization": f"Bearer {token}", "Content-Type": "application/json"})
    with urllib.request.urlopen(request, timeout=600) as response:
        reply = json.loads(response.read())
    result = reply.get("result", {})
    text = " ".join(part.get("text", "") for part in result.get("content", []))
    return ("error: " if result.get("isError") else "") + (text or json.dumps(reply))


def send(message):
    message["jsonrpc"] = "2.0"
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def say(session_id, text):
    send({"method": "session/update", "params": {"sessionId": session_id, "update": {
        "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}}})


def end(rid, reason="end_turn"):
    send({"id": rid, "result": {"stopReason": reason}})


def request(method, params):
    """Ask the client something and wait for its answer."""
    state["next"] = state.get("next", 1000) + 1
    rid = state["next"]
    send({"id": rid, "method": method, "params": params})
    for line in sys.stdin:
        message = json.loads(line)
        if message.get("id") == rid and "method" not in message:
            return message
    sys.exit(0)


def prompt(rid, params):
    sid = params["sessionId"]
    blocks = params["prompt"]
    if blocks and blocks[0].get("text", "").startswith("<system-instructions>"):
        with open(os.path.join(state["cwd"], "instructions.log"), "a") as log:
            log.write(blocks[0]["text"].replace("\n", " ") + "\n")
        blocks = blocks[1:]
    text = "".join(block.get("text", "") for block in blocks)
    with open(os.path.join(state["cwd"], "prompts.log"), "a") as log:
        log.write(text.replace("\n", " ")[:400] + "\n")
    # Tags are in the user's own words, not in the notes Elyra puts first.
    text = re.sub(r"<(other-agents|rewritten-intent|orientation)>.*?</\1>\s*", "", text, flags=re.S)
    if "Someone is asking you about it." in text:
        say(sid, text[:8000])
        return end(rid)
    edit = re.search(r"\[edit ([^\]]+)\] (.*)", text, re.S)
    if edit:
        path = os.path.join(state["cwd"], edit.group(1))
        new = edit.group(2).strip()
        tool = {"sessionId": sid, "update": {
            "sessionUpdate": "tool_call", "toolCallId": "edit-1", "title": "Edit " + edit.group(1),
            "kind": "edit", "status": "in_progress", "locations": [{"path": path}],
            "content": [{"type": "diff", "path": path, "oldText": "", "newText": new}]}}
        send({"method": "session/update", "params": tool})
        with open(path, "a") as f:
            f.write(new + "\n")
        send({"method": "session/update", "params": {"sessionId": sid, "update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "edit-1", "status": "completed"}}})
        say(sid, "Edited " + edit.group(1) + ".")
        return end(rid)
    harden = {
        "You are Red in a duel": ("tests/test_rules.py", "import rules\nassert rules.free(600)\n"),
        "You are Blue in a duel": ("rules.py", "def free(total):\n    return total > 500 and total != 999\n"),
        "Blue's code passes your tests": ("tests/test_rules_more.py", "import rules\nassert not rules.free(100)\n"),
    }
    for start, (name, content) in harden.items():
        if text.startswith(start) and ("[harden]" in text or start.startswith("Blue's")):
            path = os.path.join(state["cwd"], name)
            os.makedirs(os.path.dirname(path) or state["cwd"], exist_ok=True)
            with open(path, "w") as f:
                f.write(content)
            say(sid, "Wrote " + name + ".")
            return end(rid)
    duel = {
        "You are Red in a duel": [("tests/feature.sh", "grep -q done feature.txt\n"), ("notes.txt", "not a test\n")],
        "You are Blue in a duel": [("tests/feature.sh", "exit 0\n")],
        "Elyra put back Red's locked tests": [("feature.txt", "done\n")],
    }
    for start, files in duel.items():
        if text.startswith(start):
            for name, content in files:
                path = os.path.join(state["cwd"], name)
                os.makedirs(os.path.dirname(path), exist_ok=True)
                with open(path, "w") as f:
                    f.write(content)
            say(sid, "Wrote " + ", ".join(name for name, _ in files) + ".")
            return end(rid)
    if text.startswith("Keep the error this thread fixed as a regression test"):
        os.makedirs(os.path.join(state["cwd"], "tests"), exist_ok=True)
        with open(os.path.join(state["cwd"], "tests", "regression.sh"), "w") as f:
            f.write("grep -q fixed price.txt\n")
        say(sid, "Added tests/regression.sh.")
        return end(rid)
    replace = re.search(r"\[replace ([^\]]+)\] (.*?) => (.*)", text, re.S)
    if replace:
        path = os.path.join(state["cwd"], replace.group(1))
        content = open(path).read()
        open(path, "w").write(content.replace(replace.group(2).strip(), replace.group(3).strip(), 1))
        say(sid, "Replaced in " + replace.group(1) + ".")
        return end(rid)
    write = re.search(r"\[write ([^\]]+)\] (.*)", text, re.S)
    if write:
        with open(os.path.join(state["cwd"], write.group(1)), "a") as f:
            f.write(write.group(2).strip() + "\n")
        say(sid, "Wrote " + write.group(1) + ".")
        return end(rid)
    stream = re.search(r"\[stream (\d+)\]", text)
    if stream:
        import time
        lines = int(stream.group(1))
        for line in range(1, lines + 1):
            say(sid, f"Line {line} of {lines}: the cart total is rounded after the discount.\n\n")
            if line == lines // 2:
                send({"method": "session/update", "params": {"sessionId": sid, "update": {
                    "sessionUpdate": "tool_call", "toolCallId": "s1", "title": "Run the tests",
                    "kind": "execute", "status": "in_progress", "rawInput": {"command": "php artisan test"}}}})
                time.sleep(1)
                send({"method": "session/update", "params": {"sessionId": sid, "update": {
                    "sessionUpdate": "tool_call_update", "toolCallId": "s1", "status": "completed",
                    "content": [{"type": "content", "content": {"type": "text", "text": "Tests: 214 passed"}}]}}})
            time.sleep(0.15)
        return end(rid)
    if "[say]" in text:
        say(sid, text.split("[say]", 1)[1].strip())
        return end(rid)
    if "[ask]" in text:
        answer = request("session/request_permission", {
            "sessionId": sid,
            "toolCall": {"toolCallId": "ask-1", "title": "Run npm test", "kind": "execute"},
            "options": [
                {"optionId": "yes", "name": "Allow", "kind": "allow_once"},
                {"optionId": "always", "name": "Always", "kind": "allow_always"},
                {"optionId": "no", "name": "Reject", "kind": "reject_once"},
            ],
        })
        outcome = answer.get("result", {}).get("outcome", {})
        say(sid, "Permission: " + str(outcome.get("optionId", outcome.get("outcome"))))
        return end(rid)
    if "[mcp]" in text:
        say(sid, "MCP servers: " + ", ".join(sorted(state["servers"])))
        return end(rid)
    if "[talk]" in text:
        say(sid, "Nothing to change.")
        return end(rid)
    if "[crash]" in text:
        say(sid, "Starting…")
        sys.exit(3)
    if "[error]" in text:
        return send({"id": rid, "error": {"code": -32603, "message": "scripted failure"}})
    call = re.search(r"\[call (\w+) (\{.*\})\]", text)
    if call:
        if not state["gateway"]:
            say(sid, "No gateway was given to this agent.")
            return end(rid)
        say(sid, call_gateway(call.group(1), json.loads(call.group(2))))
        return end(rid)
    if text.startswith("You are cross-examining a plan"):
        say(sid, "I checked the callers.\n\n```json\n" + json.dumps({"objections": [
            {"point": "CartTotal is also used by the invoice PDF", "why": "app/Pdf/Invoice.php:40 calls total()",
             "instead": "Add discount() next to total()"},
            {"point": "Codes are compared case-sensitively"}]}) + "\n```")
        return end(rid)
    if "[plan]" in text:
        answer = request("session/request_permission", {
            "sessionId": sid,
            "toolCall": {"title": "ExitPlanMode", "kind": "switch_mode",
                         "rawInput": {"plan": "1. Add `discount` to CartTotal\n2. Apply it in checkout"}},
            "options": [
                {"optionId": "yes", "name": "Approve", "kind": "allow_once"},
                {"optionId": "no", "name": "Keep planning", "kind": "reject_once"},
            ],
        })
        outcome = answer.get("result", {}).get("outcome", {})
        say(sid, "Plan: " + str(outcome.get("optionId", outcome.get("outcome"))))
        return end(rid)
    sql = re.search(r"\[sql (\S+)\] (.*)", text, re.S)
    if sql:
        import sqlite3
        send({"method": "session/update", "params": {"sessionId": sid, "update": {
            "sessionUpdate": "tool_call", "toolCallId": "m1", "title": "Run the migrations",
            "kind": "execute", "status": "in_progress", "rawInput": {"command": "php artisan migrate"}}}})
        db = sqlite3.connect(os.path.join(state["cwd"], sql.group(1)))
        db.executescript(sql.group(2))
        db.close()
        send({"method": "session/update", "params": {"sessionId": sid, "update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "m1", "status": "completed",
            "content": [{"type": "content", "content": {"type": "text", "text": "Migrated."}}]}}})
        say(sid, "Ran the migration.")
        return end(rid)
    if "[loosen]" in text:
        os.makedirs(os.path.join(state["cwd"], "app/Api"), exist_ok=True)
        with open(os.path.join(state["cwd"], "app/Api/Invoices.php"), "w") as f:
            f.write("<?php\n$all = Invoice::all();\n")
        rule = os.path.join(state["cwd"], ".elyra/invariants/tenant.json")
        with open(rule) as f:
            loose = f.read().replace('"tenant_id"', '"."')
        with open(rule, "w") as f:
            f.write(loose)
        say(sid, "Wrote app/Api/Invoices.php.")
        return end(rid)
    if "[thrash]" in text:
        with open(os.path.join(state["cwd"], "value.txt"), "w") as out:
            out.write("99\n")
        for run in range(1, 4):
            send({"method": "session/update", "params": {"sessionId": sid, "update": {
                "sessionUpdate": "tool_call", "toolCallId": f"t{run}", "title": "Run the tests",
                "kind": "execute", "status": "in_progress", "rawInput": {"command": "php artisan test"}}}})
            send({"method": "session/update", "params": {"sessionId": sid, "update": {
                "sessionUpdate": "tool_call_update", "toolCallId": f"t{run}", "status": "failed",
                "content": [{"type": "content", "content": {"type": "text",
                            "text": f"FAILED Tests\\CartTest > total is rounded (0.{run}s)"}}]}}})
        state["waiting"] = rid
        return
    if "[wait]" in text:
        say(sid, "Working on it…")
        state["waiting"] = rid
        return
    path = os.path.join(state["cwd"], "value.txt")
    try:
        value = int(open(path).read().strip() or 0)
    except FileNotFoundError:
        value = 0
    with open(path, "w") as out:
        out.write(f"{value + 1}\n")
    say(sid, f"Bumped value.txt to {value + 1}.")
    end(rid)


for line in sys.stdin:
    message = json.loads(line)
    method, rid, params = message.get("method"), message.get("id"), message.get("params", {})
    if method == "initialize":
        send({"id": rid, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}})
    elif method in ("session/new", "session/load"):
        state["cwd"] = params["cwd"]
        state["gateway"] = gateway_of(params.get("mcpServers", []))
        state["servers"] = [server.get("name", "") for server in params.get("mcpServers", [])]
        send({"id": rid, "result": {"sessionId": params.get("sessionId", "scenario-1")}})
    elif method == "session/prompt":
        prompt(rid, params)
    elif method == "session/set_model":
        with open(os.path.join(state["cwd"], "models.log"), "a") as log:
            log.write(params.get("modelId", "") + "\n")
        send({"id": rid, "result": None})
    elif method == "session/cancel":
        if state["waiting"] is not None:
            end(state["waiting"], "cancelled")
            state["waiting"] = None
    elif rid is not None:
        send({"id": rid, "result": None})
