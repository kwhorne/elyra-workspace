#!/usr/bin/env python3
"""End-to-end scenarios: the real app runs headless (ELYRA_HEADLESS, no
window) in a throwaway ELYRA_HOME, driven through the agent gateway, with
agents played by agent.py.

    cargo build -p elyra-app && scripts/scenarios/run.py [scenario ...]

ELYRA_BIN overrides target/debug/elyra. Standard library only.
"""
import datetime
import json
import os
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import uuid

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
BIN = os.environ.get("ELYRA_BIN", os.path.join(ROOT, "target", "debug", "elyra"))
TOKEN = "scenario-token"
AT_LEAST_TWO = 'test "$(cat value.txt)" -ge 2 || { echo "value is $(cat value.txt), expected 2"; exit 1; }'

SCENARIOS = []


def scenario(check=None, value=0, files=None, allow_mcp_json=False, instructions=None):
    """Register a scenario with the project it runs in: its check command,
    value.txt, extra files, whether its .mcp.json is allowed and the
    instructions Elyra gives its agents."""
    def register(fn):
        SCENARIOS.append((fn.__name__, fn, {"check": check, "value": value, "files": files or {},
                                            "allow_mcp_json": allow_mcp_json,
                                            "instructions": instructions}))
        return fn
    return register


def fnv1a(data):
    """The fingerprint Elyra keeps for an allowed .mcp.json."""
    value = 0xcbf29ce484222325
    for byte in data:
        value = ((value ^ byte) * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
    return f"{value:016x}"


class Failure(Exception):
    pass


def expect(condition, message):
    if not condition:
        raise Failure(message)


def listening(port):
    try:
        socket.create_connection(("127.0.0.1", port), timeout=1).close()
        return True
    except OSError:
        return False


class World:
    """A throwaway home with one Git project per scenario, and the app."""

    def __init__(self):
        self.dir = tempfile.mkdtemp(prefix="elyra-scenarios-")
        self.home = os.path.join(self.dir, "home")
        self.projects = {}
        self.app = None
        self.port = None

    def project(self, name, check, value, files=None, allow_mcp_json=False, instructions=None):
        path = os.path.join(self.dir, name)
        os.makedirs(path)
        files = dict(files or {})
        ignored = files.pop(".gitignore", "")
        for file, text in files.items():
            os.makedirs(os.path.dirname(os.path.join(path, file)), exist_ok=True)
            with open(os.path.join(path, file), "w") as f:
                f.write(text)
        git = lambda *args: subprocess.run(["git", *args], cwd=path, check=True, capture_output=True)
        git("init", "-q")
        with open(os.path.join(path, "value.txt"), "w") as f:
            f.write(f"{value}\n")
        with open(os.path.join(path, ".gitignore"), "w") as f:
            f.write("prompts.log\nmodels.log\ninstructions.log\n" + ignored)
        git("add", ".")
        git("-c", "user.email=s@s", "-c", "user.name=s", "commit", "-qm", "start")
        self.projects[name] = {"path": path, "check": check, "allow_mcp_json": allow_mcp_json,
                               "instructions": instructions}
        return path

    def start(self, window=False):
        """Start the app: headless, or with a window that never takes focus
        (ELYRA_NO_ACTIVATE; web pages need one)."""
        log = open(os.path.join(self.dir, "app.log"), "a")
        env = dict(
            os.environ, ELYRA_HOME=self.home, RUST_LOG="info",
            **({"ELYRA_NO_ACTIVATE": "1"} if window else {"ELYRA_HEADLESS": "1"}),
            # Fake tools (gh) first on the PATH the app takes from its login shell.
            SHELL=os.path.join(HERE, "login-shell"),
            SCENARIO_PATH=os.path.join(HERE, "bin") + os.pathsep + os.environ.get("PATH", ""),
            FAKE_GH_STATE=os.path.join(self.dir, "gh.json"),
            FAKE_GROVE_STATE=os.path.join(self.dir, "grove.json"),
            ELYRA_REVIEW_POLL_SECS="2",
            ELYRA_EVENT_POLL_SECS="1",
            ELYRA_SURVIVAL_POLL_SECS="2",
        )
        self.app = subprocess.Popen([BIN], env=env, stdout=log, stderr=log)
        deadline = time.time() + 60
        while time.time() < deadline:
            self.port = self.setting("mcp_port")
            if self.port and listening(int(self.port)):
                return
            if self.app.poll() is not None:
                raise Failure(f"the app exited ({self.app.returncode}); see {log.name}")
            time.sleep(0.3)
        raise Failure("the app's gateway did not come up")

    def stop(self):
        if self.app and self.app.poll() is None:
            self.app.send_signal(signal.SIGTERM)
            try:
                self.app.wait(10)
            except subprocess.TimeoutExpired:
                self.app.kill()
                self.app.wait()

    def db(self):
        return sqlite3.connect(os.path.join(self.home, "state.db"), timeout=10)

    def setting(self, key):
        try:
            with self.db() as db:
                row = db.execute("SELECT value FROM settings WHERE key = ?", (key,)).fetchone()
                return row[0] if row else None
        except sqlite3.Error:
            return None

    def seed(self):
        """Projects, a paired gateway client and the scripted agent."""
        with self.db() as db:
            for name, project in self.projects.items():
                project_id = str(uuid.uuid4())
                db.execute(
                    "INSERT INTO projects (id, name, path, created_at, check_command, instructions) "
                    "VALUES (?, ?, ?, ?, ?, ?)",
                    (project_id, name, project["path"], "2026-01-01T00:00:00Z", project["check"],
                     project.get("instructions")),
                )
                if project["allow_mcp_json"]:
                    with open(os.path.join(project["path"], ".mcp.json"), "rb") as f:
                        fingerprint = fnv1a(f.read())
                    db.execute("INSERT INTO settings (key, value) VALUES (?, ?)",
                               (f"mcp_json_allowed:{project_id}", fingerprint))
            client = str(uuid.uuid4())
            db.execute("INSERT INTO mcp_clients (id, data) VALUES (?, ?)", (client, json.dumps({
                "id": client, "name": "Scenarios", "token": TOKEN, "scope": "full",
                "created_at": "2026-01-01T00:00:00Z"})))
            row = db.execute("SELECT value FROM settings WHERE key = 'preferences'").fetchone()
            prefs = json.loads(row[0]) if row else {}
            prefs.setdefault("providers", {})["acp"] = {
                "path": sys.executable, "args": os.path.join(HERE, "agent.py"),
                "escalation_model": "big"}
            # The scripted agent also stands in for Gemini CLI.
            prefs["providers"]["gemini"] = {
                "path": sys.executable, "args": os.path.join(HERE, "agent.py")}
            prefs["check_fix_attempts"] = 2
            # Stuck agents start over without asking (nobody clicks here).
            prefs["stuck_agents"] = "start_over"
            # Plans are cross-examined by the scripted agent standing in for Gemini.
            prefs["cross_examine_with"] = "gemini"
            prefs["agent_gateway"] = True
            prefs["check_updates"] = False
            db.execute("INSERT OR REPLACE INTO settings (key, value) VALUES ('preferences', ?)",
                       (json.dumps(prefs),))

    # ---- the gateway ------------------------------------------------------

    def call_raw(self, message):
        request = urllib.request.Request(
            f"http://127.0.0.1:{self.port}/mcp",
            data=json.dumps(message).encode(),
            headers={"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"},
        )
        try:
            with urllib.request.urlopen(request, timeout=300) as response:
                body = response.read()
                return json.loads(body) if body else {}
        except urllib.error.HTTPError as err:
            raise Failure(f"gateway: HTTP {err.code}") from err

    def tool(self, tool_name, **arguments):
        reply = self.call_raw({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                               "params": {"name": tool_name, "arguments": arguments}})
        expect("result" in reply, f"{tool_name}: {reply}")
        text = reply["result"]["content"][0]["text"]
        expect(not reply["result"]["isError"], f"{tool_name}: {text}")
        return text

    def new_thread(self, project, prompt):
        text = self.tool("create_thread", project=project, prompt=prompt, provider="acp")
        return json.loads(text)["thread_id"]

    def wait(self, thread, seconds=120):
        return self.tool("wait_for_thread", thread_id=thread, timeout_seconds=seconds)

    # ---- what happened -----------------------------------------------------

    def items(self, thread):
        with self.db() as db:
            rows = db.execute(
                "SELECT content FROM transcript_items WHERE thread_id = ? ORDER BY seq", (thread,)
            ).fetchall()
        return [json.loads(row[0]) for row in rows]

    def status(self, thread):
        with self.db() as db:
            return db.execute("SELECT status FROM threads WHERE id = ?", (thread,)).fetchone()[0]

    def value(self, project):
        with open(os.path.join(self.projects[project]["path"], "value.txt")) as f:
            return int(f.read().strip())

    def prompts(self, project):
        path = os.path.join(self.projects[project]["path"], "prompts.log")
        return open(path).read().splitlines() if os.path.exists(path) else []


def checks_of(items):
    return [item["passed"] for item in items if item["kind"] == "check"]


# ---- scenarios --------------------------------------------------------------


@scenario(check=AT_LEAST_TWO, value=0)
def failed_checks_go_back_to_the_agent(world, project):
    thread = world.new_thread(project, "Make the value right")
    reply = world.wait(thread)
    expect("Status: idle" in reply, f"done when green: {reply}")
    items = world.items(thread)
    expect(checks_of(items) == [False, True], f"checks: {checks_of(items)}")
    expect(world.value(project) == 2, f"value {world.value(project)}")
    expect(len(world.prompts(project)) == 2, "one automatic fix")
    expect("checks failed" in world.prompts(project)[1], "the fix carries the failure")


@scenario(check=AT_LEAST_TWO, value=-5)
def checks_hand_over_after_the_attempts(world, project):
    thread = world.new_thread(project, "Make the value right")
    world.wait(thread)
    items = world.items(thread)
    expect(checks_of(items) == [False, False, False], f"checks: {checks_of(items)}")
    expect(world.status(thread) == "failed", f"status {world.status(thread)}")
    expect(any(i["kind"] == "notice" and "over to you" in i["text"] for i in items), "said so")


@scenario(check=AT_LEAST_TWO, value=-5)
def a_second_fix_gets_the_escalation_model(world, project):
    thread = world.new_thread(project, "Make the value right")
    world.wait(thread)
    models = os.path.join(world.projects[project]["path"], "models.log")
    switched = open(models).read().split() if os.path.exists(models) else []
    expect(switched == ["big"], f"switched to {switched}")
    notices = [i["text"] for i in world.items(thread) if i["kind"] == "notice"]
    expect(any("model big" in n for n in notices), f"said so: {notices}")
    with world.db() as db:
        model = db.execute("SELECT model FROM threads WHERE id = ?", (thread,)).fetchone()[0]
    expect(model is None, f"back to its own model, not {model}")


@scenario(check="echo checked; exit 1", value=0)
def turns_that_change_nothing_are_not_checked(world, project):
    thread = world.new_thread(project, "[talk] Just answer")
    world.wait(thread)
    expect(checks_of(world.items(thread)) == [], "no checks")
    expect(world.status(thread) == "idle", f"status {world.status(thread)}")


@scenario(check="sleep 60", value=0)
def stop_ends_running_checks(world, project):
    thread = world.new_thread(project, "Change something")
    deadline = time.time() + 30
    while not any(i["kind"] == "turn_summary" for i in world.items(thread)):
        expect(time.time() < deadline, "the turn did not end")
        time.sleep(0.2)
    time.sleep(1)  # the checks are running now
    started = time.time()
    world.tool("interrupt_thread", thread_id=thread)
    world.wait(thread, 30)
    expect(time.time() - started < 10, "stopped quickly")
    checks = [i for i in world.items(thread) if i["kind"] == "check"]
    expect(len(checks) == 1 and not checks[0]["passed"], f"checks: {checks}")
    expect(world.status(thread) != "running", "not running")


@scenario()
def an_agent_that_crashes_mid_turn(world, project):
    thread = world.new_thread(project, "[crash] Go")
    world.wait(thread, 30)
    expect(world.status(thread) != "running", f"status {world.status(thread)}")
    # The next message starts the agent again.
    world.tool("send_message", thread_id=thread, text="Try again")
    world.wait(thread, 30)
    expect(world.value(project) == 1, f"value {world.value(project)}")


@scenario()
def an_agent_that_fails_the_turn(world, project):
    thread = world.new_thread(project, "[error] Go")
    world.wait(thread, 30)
    items = world.items(thread)
    expect(world.status(thread) == "failed", f"status {world.status(thread)}")
    expect(any(i["kind"] == "notice" and i.get("is_error") for i in items), "the error is shown")


@scenario()
def stop_cancels_a_long_turn(world, project):
    thread = world.new_thread(project, "[wait] Take your time")
    time.sleep(1.5)
    world.tool("interrupt_thread", thread_id=thread)
    reply = world.wait(thread, 20)
    expect("Status: running" not in reply, reply)
    expect(world.status(thread) != "running", f"status {world.status(thread)}")


@scenario()
def agents_reach_the_gateway_as_themselves(world, project):
    thread = world.new_thread(project, '[call list_threads {"project": "%s"}]' % project)
    reply = world.wait(thread, 30)
    expect(thread in reply, f"the agent saw its own thread: {reply[:300]}")


@scenario()
def agents_propose_automations_for_the_user_to_accept(world, project):
    schedule = '{"kind": "daily", "time": "02:00"}'
    thread = world.new_thread(
        project,
        '[call propose_automation {"name": "Nightly deps", "prompt": "Check for outdated dependencies", "schedule": %s}]'
        % schedule,
    )
    reply = world.wait(thread, 30)
    expect("as a card in this thread" in reply, reply[-300:])
    proposals = [i for i in world.items(thread) if i["kind"] == "automation_proposal"]
    expect(len(proposals) == 1, f"one card: {proposals}")
    expect(proposals[0]["automation"]["name"] == "Nightly deps", "the proposed automation")
    expect("outcome" not in proposals[0], "the user hasn't decided")
    with world.db() as db:
        expect(db.execute("SELECT COUNT(*) FROM automations").fetchone()[0] == 0, "nothing scheduled yet")
    # A schedule that never runs is refused.
    thread = world.new_thread(
        project,
        '[call propose_automation {"name": "Past", "prompt": "x", "schedule": {"kind": "once", "at": "2020-01-01T00:00:00Z"}}]',
    )
    expect("never runs" in world.wait(thread, 30), "refused")
    # Only agents in a thread can propose.
    try:
        world.tool("propose_automation", name="x", prompt="x", schedule={"kind": "interval", "minutes": 5})
        raise Failure("a client could propose")
    except Failure as err:
        expect("Only an agent" in str(err), str(err))


MCP_JSON = '{"mcpServers": {"probe": {"command": "/bin/cat", "env": {"MODE": "${MISSING:-test}"}}}}'


@scenario(files={".mcp.json": MCP_JSON}, allow_mcp_json=True)
def an_allowed_mcp_json_reaches_other_agents(world, project):
    thread = world.new_thread(project, "[mcp] Which servers?")
    reply = world.wait(thread, 30)
    expect("probe" in reply and "elyra" in reply, reply[-200:])


@scenario(files={".mcp.json": MCP_JSON}, allow_mcp_json=True)
def servers_that_stay_the_same_stay_allowed(world, project):
    # Allowing remembers each server; boost:update writing the file again
    # with one more server keeps the others shared.
    with world.db() as db:
        project_id = db.execute("SELECT id FROM projects WHERE name = ?", (project,)).fetchone()[0]
        spec = json.loads(MCP_JSON)["mcpServers"]["probe"]
        entry = "probe\0" + json.dumps(spec, separators=(",", ":"), sort_keys=True)
        db.execute("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)",
                   (f"mcp_json_servers:{project_id}", fnv1a(entry.encode())))
    path = world.projects[project]["path"]
    servers = json.loads(MCP_JSON)
    servers["mcpServers"]["fresh"] = {"command": "/bin/echo"}
    with open(os.path.join(path, ".mcp.json"), "w") as f:
        json.dump(servers, f, indent=4)
    thread = world.new_thread(project, "[mcp] Which servers?")
    reply = world.wait(thread, 30)
    expect("probe" in reply and "fresh" not in reply, "the unchanged one only: " + reply[-200:])


@scenario(files={"composer.json": '{"require": {"laravel/framework": "^13.0"}}', "artisan": ""})
def a_worktree_gets_what_git_leaves_out(world, project):
    path = world.projects[project]["path"]
    with open(os.path.join(path, ".gitignore"), "a") as f:
        f.write(".env\nvendor/\n")
    with open(os.path.join(path, ".env"), "w") as f:
        f.write("APP_ENV=local\n")
    os.makedirs(os.path.join(path, "vendor"))
    with open(os.path.join(path, "vendor", "autoload.php"), "w") as f:
        f.write("<?php\n")
    subprocess.run(["git", "-c", "user.email=s@s", "-c", "user.name=s", "commit", "-qam", "ignore"],
                   cwd=path, check=True)
    text = world.tool("create_thread", project=project, prompt="[talk]", provider="acp", worktree=True)
    thread = json.loads(text)["thread_id"]
    world.wait(thread, 60)
    with world.db() as db:
        environment = db.execute("SELECT environment FROM threads WHERE id = ?", (thread,)).fetchone()[0]
    worktree = json.loads(environment).get("path")
    expect(worktree and worktree != path, f"a worktree: {environment}")
    expect(os.path.isfile(os.path.join(worktree, ".env")), "the .env came along")
    expect(os.path.isfile(os.path.join(worktree, "vendor", "autoload.php")), "and vendor/")
    notices = [i["text"] for i in world.items(thread) if i["kind"] == "notice"]
    expect(any(n.startswith("Copied into the worktree") and ".env" in n for n in notices), str(notices))


@scenario(files={".mcp.json": MCP_JSON})
def an_mcp_json_nobody_allowed_is_not_passed_on(world, project):
    thread = world.new_thread(project, "[mcp] Which servers?")
    reply = world.wait(thread, 30)
    expect("probe" not in reply and "elyra" in reply, reply[-200:])


@scenario()
def agents_save_journeys_with_the_project(world, project):
    steps = [{"open": "http://shop.test/"}, {"click": {"text": "Add to cart"}}]
    thread = world.new_thread(project, "[call browser_save_journey %s]" % json.dumps(
        {"name": "Add to cart", "steps": steps, "expect": ["1 item"]}))
    reply = world.wait(thread, 30)
    expect("Saved" in reply and "3 steps" in reply, reply[-300:])
    path = os.path.join(world.projects[project]["path"], ".elyra", "journeys", "add-to-cart.json")
    saved = json.load(open(path))
    expect(saved["steps"][-1] == {"expect": {"text": "1 item"}}, saved)
    thread = world.new_thread(project, "[call browser_list_journeys {}]")
    expect("Add to cart" in world.wait(thread, 30), "listed")
    # A journey that proves nothing is refused.
    thread = world.new_thread(project, "[call browser_save_journey %s]" % json.dumps(
        {"name": "Nothing", "steps": steps}))
    expect("expect step" in world.wait(thread, 30), "refused without expect")


@scenario()
def agents_propose_rules_for_the_user_to_keep(world, project):
    thread = world.new_thread(project, '[call propose_rule {"rule": "Validate requests with Form Requests.", "reason": "you said so"}]')
    reply = world.wait(thread, 30)
    expect("as a card" in reply, reply[-200:])
    cards = [i for i in world.items(thread) if i["kind"] == "rule_proposal"]
    expect(len(cards) == 1 and cards[0]["rule"] == "Validate requests with Form Requests.", cards)
    expect("outcome" not in cards[0], "the user hasn't decided")
    expect(not os.path.exists(os.path.join(world.projects[project]["path"], "AGENTS.md")), "no file written yet")


def github(world, **state):
    with open(os.path.join(world.dir, "gh.json"), "w") as f:
        json.dump(state, f)


def pull_request(head, commits, state="OPEN", reviewed="c1", requested=False):
    return {
        "title": "Fix totals", "url": "https://github.com/acme/shop/pull/7", "state": state,
        "headRefOid": head, "commits": [{"oid": c} for c in commits],
        "reviews": [{"author": {"login": "kh"}, "state": "COMMENTED", "commit": {"oid": reviewed}}],
        "reviewRequests": [{"login": "kh"}] if requested else [],
    }


@scenario()
def a_reviewed_pull_request_comes_back_when_it_changes(world, project):
    github(world, login="kh", pr=pull_request("c1", ["c1"]))
    thread = world.new_thread(project, "[say] Posted the review: https://github.com/acme/shop/pull/7#pullrequestreview-1")
    world.wait(thread, 30)
    time.sleep(3)  # followed now
    github(world, login="kh", pr=pull_request("c3", ["c1", "c2", "c3"], requested=True))
    deadline = time.time() + 20
    cards = []
    while time.time() < deadline and not cards:
        cards = [i for i in world.items(thread) if i["kind"] == "pr_update"]
        time.sleep(0.5)
    expect(len(cards) == 1, f"one card: {cards}")
    card = cards[0]
    expect((card["number"], card["commits"], card["requested"], card["from"], card["to"]) == (7, 2, True, "c1", "c3"), card)
    time.sleep(5)
    expect(len([i for i in world.items(thread) if i["kind"] == "pr_update"]) == 1, "told once")
    # Merged: no longer followed.
    github(world, login="kh", pr=pull_request("c3", ["c1", "c2", "c3"], state="MERGED"))
    deadline = time.time() + 20
    while time.time() < deadline:
        if any(i["kind"] == "notice" and "merged" in i["text"] for i in world.items(thread)):
            break
        time.sleep(0.5)
    else:
        raise Failure("no word about the merge")


RUST = """pub struct Cart { total: u32 }

impl Cart {
    pub fn total(&self) -> u32 { discount(self.total) }
}

fn discount(amount: u32) -> u32 { amount * 9 / 10 }
"""


@scenario(files={"lib.rs": RUST})
def agents_look_up_symbols(world, project):
    thread = world.new_thread(project, '[call symbols {"name": "discount"}]')
    reply = world.wait(thread, 60)
    expect("Definitions (1):" in reply and "lib.rs:7" in reply, reply[-400:])
    expect("References (1):" in reply and "in total" in reply, "the caller: " + reply[-400:])
    # A client names the project.
    text = world.tool("symbols", name="Cart", mode="definitions", project=project)
    expect("struct Cart" in text, text)


@scenario(files={"lib.rs": "// written by hand before any agent\n"})
def lines_lead_back_to_the_message_that_wrote_them(world, project):
    thread = world.new_thread(project, "[write lib.rs] fn discount(amount: u32) -> u32 { amount * 9 / 10 }")
    world.wait(thread, 30)
    world.tool("set_thread_title", thread_id=thread, title="Add the discount")
    time.sleep(1.5)  # the turn's lines are recorded after it ends
    why = world.tool("why", path="lib.rs", line=2, project=project)
    expect("Written in the thread “Add the discount”" in why, why)
    expect("[write lib.rs] fn discount" in why and "Wrote lib.rs." in why, "the message and the answer: " + why)
    expect("No person has marked it as read yet." in why, "nobody has read it: " + why)
    by_hand = world.tool("why", path="lib.rs", line=1, project=project)
    expect("No agent in Elyra Workspace is recorded" in by_hand, by_hand)
    history = world.tool("history", path="lib.rs", project=project)
    expect("“Add the discount”" in history and "1 line" in history, history)
    by_symbol = world.tool("history", symbol="discount", project=project)
    expect(by_symbol.startswith("discount: lib.rs:2") and "Add the discount" in by_symbol, by_symbol)


@scenario(files={"lib.rs": "// written by hand before any agent\n"})
def the_agent_that_wrote_a_line_says_why(world, project):
    author = world.new_thread(project, "[write lib.rs] fn discount(amount: u32) -> u32 { amount * 9 / 10 }")
    world.wait(author, 30)
    world.tool("send_message", thread_id=author, text="[write lib.rs] fn shipping() -> u32 { 49 }")
    world.wait(author, 30)
    # The other-agents note names it by title; keep the messages' tags out of it.
    world.tool("set_thread_title", thread_id=author, title="Discount and shipping")
    time.sleep(1.5)  # the turn's lines are recorded after it ends
    asker = world.new_thread(
        project, '[call ask_author {"path": "lib.rs", "line": 2, "question": "Why nine tenths?"}]')
    reply = world.wait(asker, 90)
    expect("The agent that wrote lib.rs:2 answered" in reply, reply[-600:])
    expect("<earlier-conversation>" in reply and "[write lib.rs] fn discount" in reply,
           "it has the conversation that wrote it: " + reply[-1500:])
    expect("[write lib.rs] fn shipping" not in reply, "but not what came after: " + reply[-1500:])
    expect("What that turn changed in the file:" in reply and "+fn discount" in reply,
           "and what that turn changed: " + reply[-1500:])
    expect("fn shipping() -> u32 { 49 }" in reply and ">    2  fn discount" in reply,
           "and the code as it is now: " + reply[-1500:])
    expect(reply.rstrip().endswith("Question: Why nine tenths?"), reply[-300:])
    with world.db() as db:
        chat = db.execute("SELECT title, parent_id, permission_mode FROM threads WHERE title LIKE 'Why%'").fetchone()
    expect(chat is not None and chat[0] == "Why · lib.rs:2" and chat[1] == asker and chat[2] == "plan",
           f"a read-only side chat of the asking thread: {chat}")
    by_hand = world.call_raw({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "ask_author", "arguments": {"path": "lib.rs", "line": 1, "project": project}}})
    text = by_hand["result"]["content"][0]["text"]
    expect(by_hand["result"]["isError"] and "no agent in Elyra Workspace is recorded" in text, text)


@scenario(files={"composer.json": "{}"})
def app_errors_lead_back_to_the_instruction(world, project):
    path = world.projects[project]["path"]
    os.makedirs(os.path.join(path, "app"))
    os.makedirs(os.path.join(path, "storage", "logs"))
    thread = world.new_thread(project, "[write app/Cart.php] return $item['price'];")
    world.wait(thread, 30)
    world.tool("set_thread_title", thread_id=thread, title="Cart prices")
    time.sleep(1.5)  # the turn's lines are recorded after it ends
    log = ('[2026-10-15 12:00:02] local.ERROR: Undefined array key "price" {"exception":"[object] '
           '(ErrorException(code: 0): Undefined array key \\"price\\" at /var/www/html/app/Cart.php:1)\n'
           '[stacktrace]\n#0 /var/www/html/vendor/laravel/framework/src/X.php(9): x()\n'
           '#1 /var/www/html/app/Cart.php(1): y()\n"}\n')
    with open(os.path.join(path, "storage", "logs", "laravel.log"), "w") as f:
        f.write(log)
    text = world.tool("error_origin", project=project)
    expect('ERROR: Undefined array key "price"' in text, text)
    expect("Failing line in the app's code: app/Cart.php:1:" in text, "found from the container's path: " + text)
    expect("Written by the agent in “Cart prices”" in text and "[write app/Cart.php]" in text, text)


@scenario(files={"tax.rs": "// VAT\n"})
def rewriting_another_instructions_lines_is_noticed(world, project):
    author = world.new_thread(project, "[write tax.rs] if customer.is_foreign() { return 0; }")
    world.wait(author, 30)
    world.tool("set_thread_title", thread_id=author, title="VAT for foreign customers")
    time.sleep(1.5)  # the turn's lines are recorded after it ends
    tidy = world.new_thread(
        project, "[replace tax.rs] if customer.is_foreign() { return 0; } => let vat = total / 4;")
    world.wait(tidy, 30)
    time.sleep(1.5)
    cards = [i for i in world.items(tidy) if i["kind"] == "rewrote"]
    expect(len(cards) == 1, f"one card: {[i['kind'] for i in world.items(tidy)]}")
    intent = cards[0]["instructions"][0]
    expect(intent["title"] == "VAT for foreign customers" and intent["files"] == ["tax.rs"]
           and intent["count"] == 1 and intent["instruction"].startswith("[write tax.rs] if customer"), str(intent))
    expect("is_foreign" in intent["lines"][0], str(intent))
    world.tool("send_message", thread_id=tidy, text="[talk] carry on")
    world.wait(tidy, 30)
    prompt = world.prompts(project)[-1]  # the log keeps a prompt's start only
    expect(prompt.startswith("<rewritten-intent>") and "“VAT for foreign customers”" in prompt,
           "the agent hears of it: " + prompt[:300])
    # Moving lines isn't taking them out, and the author's own later turns aren't flagged.
    world.tool("send_message", thread_id=author, text="[write tax.rs] // reviewed")
    world.wait(author, 30)
    time.sleep(1.5)
    expect(not [i for i in world.items(author) if i["kind"] == "rewrote"], "nothing to flag")


@scenario(files={"lib.rs": RUST})
def parallel_agents_see_what_the_others_change(world, project):
    first = world.new_thread(project, "[edit lib.rs] fn member_discount(total: u32) -> u32 { total * 85 / 100 }")
    world.wait(first, 30)
    world.tool("set_thread_title", thread_id=first, title="Member discount")
    second = world.new_thread(project, "[edit lib.rs] fn shipping(total: u32) -> u32 { 49 }")
    world.wait(second, 30)
    time.sleep(1.5)  # a turn's files are put on the board after it ends
    prompt = next((p for p in world.prompts(project) if "fn shipping" in p), "")
    expect(prompt.startswith("<other-agents>") and "“Member discount”" in prompt
           and "lib.rs: member_discount" in prompt, "the prompt says what the other changed: " + prompt)
    told = lambda thread: [i["text"] for i in world.items(thread) if i["kind"] == "notice"]
    expect(any(n.startswith("“Member discount”") and "also changed lib.rs" in n and "same folder" in n
               for n in told(second)), f"the second is told: {told(second)}")
    expect(any("also changed lib.rs" in n for n in told(first)), f"and the first: {told(first)}")
    expect(sum("also changed lib.rs" in n for n in told(second)) == 1, "once, not per edit")
    board = world.tool("intent_board", project=project, thread_id=second)
    expect("“Member discount”" in board and "lib.rs: member_discount" in board
           and "shipping" not in board, "the board leaves the asker out: " + board)


@scenario(instructions="Answer in Norwegian.")
def acp_agents_get_the_instructions_once(world, project):
    thread = world.new_thread(project, "[say] first")
    world.wait(thread, 30)
    world.tool("send_message", thread_id=thread, text="[say] second")
    world.wait(thread, 30)
    expect(world.prompts(project) == ["[say] first", "[say] second"], f"prompts: {world.prompts(project)}")
    path = os.path.join(world.projects[project]["path"], "instructions.log")
    given = open(path).read().splitlines() if os.path.exists(path) else []
    expect(len(given) == 1 and "Answer in Norwegian." in given[0],
           f"the first prompt carries them, the second doesn't: {given}")


@scenario(files={"AGENTS.md": "# Rules\n\nUse Pest for tests.\n"})
def gemini_gets_the_agents_md_it_wouldnt_read(world, project):
    settings = os.path.expanduser("~/.gemini/settings.json")
    if os.path.exists(settings) and "AGENTS.md" in open(settings).read():
        return  # this Gemini reads AGENTS.md itself
    text = world.tool("create_thread", project=project, prompt="[say] hi", provider="gemini")
    thread = json.loads(text)["thread_id"]
    world.wait(thread, 30)
    path = os.path.join(world.projects[project]["path"], "instructions.log")
    given = open(path).read() if os.path.exists(path) else ""
    expect("The project's AGENTS.md" in given and "Use Pest for tests." in given,
           "Gemini gets AGENTS.md: " + given[:300])


@scenario()
def agents_find_earlier_threads(world, project):
    old = world.new_thread(project, "[say] The flaky checkout test was a timezone bug in the Rabatt model.")
    world.wait(old, 30)
    world.tool("set_thread_title", thread_id=old, title="Flaky checkout test")
    other = world.new_thread(project, "[say] Nothing to see here.")
    world.wait(other, 30)
    # Every word must match (as a prefix), across messages and replies.
    found = world.tool("search_threads", query="timezone rabat")
    expect("“Flaky checkout test”" in found and old in found and other not in found, found)
    expect(world.tool("search_threads", query="\"bug in the\"").count("thread_id") == 1, "a phrase")
    expect("Nothing in any thread" in world.tool("search_threads", query="kubernetes"), "no match")
    # An agent asks from its own thread.
    asking = world.new_thread(project, '[call search_threads {"query": "flaky checkout"}]')
    reply = world.wait(asking, 30)
    expect("Flaky checkout test" in reply, "the agent finds it: " + reply[-300:])


@scenario(files={"lib.rs": RUST})
def a_branch_reads_as_the_instructions_behind_it(world, project):
    thread = world.new_thread(project, "[write cart.rs] fn member_discount(total: u32) -> u32 { total * 85 / 100 }")
    world.wait(thread, 30)
    world.tool("set_thread_title", thread_id=thread, title="Member discount")
    world.tool("send_message", thread_id=thread, text="[write notes.md] Shipping is free above 500 kroner.")
    world.wait(thread, 30)
    time.sleep(1.5)  # a turn's lines are recorded after it ends
    with open(os.path.join(world.projects[project]["path"], "lib.rs"), "a") as f:
        f.write("fn written_by_hand() -> u32 { 42 }\n")
    text = world.tool("changes_by_instruction", project=project)
    first = text.find("### [write cart.rs] fn member_discount")
    second = text.find("### [write notes.md] Shipping is free")
    by_hand = text.find("### Not written by an agent in Elyra Workspace")
    expect(-1 < first < second < by_hand, "the instructions in order, by hand last: " + text)
    expect("Member discount · " in text and "- `cart.rs` (+1)" in text and "- `notes.md` (+1)" in text, text)
    expect(text[by_hand:].count("- `lib.rs` (+1)") == 1, "the line written by hand: " + text[by_hand:])


@scenario()
def who_broke_it_names_the_instruction(world, project):
    path = world.projects[project]["path"]
    for name, text in [("a.txt", "alpha"), ("broken.txt", "this file breaks the build"),
                       ("c.txt", "gamma")]:
        thread = world.new_thread(project, f"[write {name}] {text}")
        world.wait(thread, 30)
        # A plain title: the next thread's list of what the others changed
        # names it, and the scripted agent would follow a tag in it.
        world.tool("set_thread_title", thread_id=thread, title=f"Add {name}")
        # One turn after the other: the next one's checkpoint has this file.
        deadline = time.time() + 10
        while not os.path.exists(os.path.join(path, name)):
            expect(time.time() < deadline, f"{name} was not written")
            time.sleep(0.1)
        time.sleep(0.5)
    found = world.tool("who_broke_it", project=project, command="test ! -f broken.txt")
    expect("started failing with the turn for this message" in found
           and "[write broken.txt] this file breaks the build" in found, found)
    expect("check runs" in found, found)
    # The working tree is as it was, and no temporary checkout is left behind.
    expect(sorted(f for f in os.listdir(path) if f.endswith(".txt")) == ["a.txt", "broken.txt", "c.txt", "value.txt"],
           f"files: {os.listdir(path)}")
    worktrees = subprocess.run(["git", "worktree", "list"], cwd=path, capture_output=True, text=True).stdout
    expect(worktrees.count("\n") == 1, "the temporary checkout is gone: " + worktrees)
    passes = world.tool("who_broke_it", project=project, command="true")
    expect("passes in a clean copy" in passes, passes)
    always = world.tool("who_broke_it", project=project, command="false")
    expect("already failed before the oldest turn" in always, always)


@scenario()
def an_instruction_can_be_taken_back(world, project):
    path = world.projects[project]["path"]
    thread = world.new_thread(project, "[write a.txt] alpha")
    world.wait(thread, 30)
    for text in ["[write b.txt] beta", "[write a.txt] alpha again"]:
        world.tool("send_message", thread_id=thread, text=text)
        world.wait(thread, 30)
    time.sleep(1.5)  # a turn's end is kept once its lines are recorded
    ends = [i.get("after") for i in world.items(thread) if i["kind"] == "turn_summary"]
    expect(len(ends) == 3 and all(ends), f"each turn's end is kept: {ends}")
    read = lambda name: open(os.path.join(path, name)).read() if os.path.exists(os.path.join(path, name)) else None
    # The middle one: the file it made goes, the rest stays.
    undone = world.tool("undo_instruction", thread_id=thread, instruction=2)
    expect("Undid “[write b.txt] beta”" in undone and "Back as before it: b.txt" in undone, undone)
    expect(read("b.txt") is None and read("a.txt") == "alpha\nalpha again\n", f"a.txt: {read('a.txt')!r}")
    # The first one: a.txt changed again since, so it is left for the agent.
    kept = world.tool("undo_instruction", thread_id=thread, instruction=1)
    expect("left as they are: a.txt" in kept and read("a.txt") == "alpha\nalpha again\n", kept)
    cards = [i for i in world.items(thread) if i["kind"] == "undo"]
    expect(len(cards) == 2 and cards[0]["reverted"] == ["b.txt"] and cards[1]["kept"] == ["a.txt"], cards)


@scenario(files={"f.txt": "start\n"})
def conflicts_say_what_each_side_was_for(world, project):
    path = world.projects[project]["path"]
    git = lambda *args: subprocess.run(["git", "-c", "user.email=s@s", "-c", "user.name=s", *args],
                                       cwd=path, check=True, capture_output=True, text=True).stdout
    main = git("rev-parse", "--abbrev-ref", "HEAD").strip()
    one = world.new_thread(project, "[write f.txt] rounded after the discount")
    world.wait(one, 30)
    world.tool("set_thread_title", thread_id=one, title="Round after discount")
    time.sleep(1.5)
    git("commit", "-qam", "one")
    git("checkout", "-q", "-b", "two", "HEAD~1")
    two = world.new_thread(project, "[write f.txt] member price first")
    world.wait(two, 30)
    world.tool("set_thread_title", thread_id=two, title="Member price")
    time.sleep(1.5)
    git("commit", "-qam", "two")
    git("checkout", "-q", main)
    subprocess.run(["git", "merge", "two"], cwd=path, capture_output=True)
    text = world.tool("conflict_context", project=project)
    expect("### `f.txt`, line 2" in text, text)
    ours = text.find("Ours (HEAD)")
    theirs = text.find("Theirs (two)")
    expect(-1 < ours < theirs, text)
    expect("“[write f.txt] rounded after the discount” (thread “Round after discount”" in text[ours:theirs], text)
    expect("“[write f.txt] member price first” (thread “Member price”" in text[theirs:], text)
    git("merge", "--abort")
    expect("no merge conflicts" in world.tool("conflict_context", project=project), "none after the abort")


@scenario()
def a_branch_restacks_by_instruction(world, project):
    path = world.projects[project]["path"]
    git = lambda *args: subprocess.run(["git", "-c", "user.email=s@s", "-c", "user.name=s", *args],
                                       cwd=path, check=True, capture_output=True, text=True).stdout
    git("checkout", "-q", "-b", "feature")
    thread = world.new_thread(project, "[write cart.rs] fn total() -> u32 { 0 }")
    world.wait(thread, 30)
    world.tool("set_thread_title", thread_id=thread, title="Cart")
    world.tool("send_message", thread_id=thread, text="[write shipping.rs] fn shipping() -> u32 { 49 }")
    world.wait(thread, 30)
    time.sleep(1.5)
    git("add", "-A")
    git("commit", "-qm", "wip")  # one commit, mixing both instructions
    world.tool("send_message", thread_id=thread, text="[write notes.md] Free shipping above 500.")
    world.wait(thread, 30)
    time.sleep(1.5)
    with open(os.path.join(path, "README.md"), "w") as f:
        f.write("Written by hand.\n")
    text = world.tool("restack_preview", project=project)
    expect(text.startswith("4 commits on top of"), text)
    # Conventional Commits is on by default: titles that don't follow it are chores.
    order = [text.find("- chore: [write cart.rs]"), text.find("- chore: [write shipping.rs]"),
             text.find("- chore: [write notes.md]"), text.find("- chore: other changes")]
    expect(all(i >= 0 for i in order) and order == sorted(order), "in the order asked: " + text)
    expect("It replaces the branch's 1 commit since" in text, text)


def wait_for(what, condition, seconds=40):
    deadline = time.time() + seconds
    while time.time() < deadline:
        value = condition()
        if value:
            return value
        time.sleep(0.5)
    raise Failure("timed out waiting for " + what)


def add_automation(world, project, name, prompt, schedule):
    """An automation as the editor saves it, for the scripted agent."""
    with world.db() as db:
        project_id = db.execute("SELECT id FROM projects WHERE name = ?", (project,)).fetchone()[0]
        automation_id = str(uuid.uuid4())
        db.execute("INSERT INTO automations (id, data) VALUES (?, ?)", (automation_id, json.dumps({
            "id": automation_id, "name": name, "project_id": project_id, "provider": "custom_acp",
            "permission_mode": "accept_edits", "prompt": prompt, "schedule": schedule,
            "enabled": True, "created_at": "2026-10-18T08:00:00Z"})))
    return automation_id


def automation(world, automation_id):
    with world.db() as db:
        row = db.execute("SELECT data FROM automations WHERE id = ?", (automation_id,)).fetchone()
    return json.loads(row[0])


@scenario()
def a_failing_ci_run_starts_an_automation(world, project):
    gh = os.path.join(world.dir, "gh.json")
    run = lambda n: {"databaseId": n, "workflowName": "CI", "displayTitle": "Round totals",
                     "headBranch": "main", "url": f"https://github.com/o/r/actions/runs/{n}"}
    with open(gh, "w") as f:
        json.dump({"login": "kh", "runs": [run(100)]}, f)
    automation_id = add_automation(world, project, "Fix CI", "[say] On it.",
                                   {"kind": "on", "event": {"kind": "ci_failed", "branch": "main"}})
    wait_for("the baseline", lambda: automation(world, automation_id).get("event_cursor") == "100")
    with open(gh, "w") as f:
        json.dump({"login": "kh", "runs": [run(101), run(100)],
                   "logs": {"101": "test cart::rounds_after_discount ... FAILED"}}, f)

    def started():
        with world.db() as db:
            return db.execute("SELECT id FROM threads WHERE title = 'Fix CI · CI failed'").fetchone()
    thread = wait_for("a thread for the failure", started)[0]
    world.wait(thread, 30)
    prompt = next(i["text"] for i in world.items(thread) if i["kind"] == "user")
    expect(prompt.startswith("[say] On it.\n\nWhat happened (from outside Elyra Workspace"), prompt[:200])
    expect("“CI” failed on main for “Round totals”" in prompt
           and "test cart::rounds_after_discount ... FAILED" in prompt, "the failure and its log: " + prompt)
    expect(automation(world, automation_id)["event_cursor"] == "101", "it starts once")
    with world.db() as db:
        runs = db.execute("SELECT COUNT(*) FROM threads WHERE title LIKE 'Fix CI%'").fetchone()[0]
    expect(runs == 1, f"one run, not {runs}")


@scenario()
def comments_on_my_pull_request_start_an_automation(world, project):
    gh = os.path.join(world.dir, "gh.json")
    pr = {"number": 12, "title": "Round totals", "url": "https://github.com/o/r/pull/12"}
    with open(gh, "w") as f:
        json.dump({"login": "kh", "my_prs": [pr], "comments": [], "reviews": []}, f)
    automation_id = add_automation(world, project, "Answer reviews", "Address the review comments.",
                                   {"kind": "on", "event": {"kind": "pr_comment"}})
    wait_for("the baseline", lambda: automation(world, automation_id).get("event_cursor"))
    later = (datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(minutes=1)).strftime("%Y-%m-%dT%H:%M:%SZ")
    comments = [
        {"user": {"login": "kh"}, "body": "My own note", "created_at": later},
        {"user": {"login": "dependabot[bot]"}, "body": "Bump", "created_at": later},
        {"user": {"login": "ada"}, "body": "Round after the discount, please.", "created_at": later,
         "path": "src/cart.rs", "line": 3},
    ]
    with open(gh, "w") as f:
        json.dump({"login": "kh", "my_prs": [pr], "comments": comments, "reviews": []}, f)

    def started():
        with world.db() as db:
            return db.execute("SELECT id FROM threads WHERE title = 'Answer reviews · PR #12 comments'").fetchone()
    thread = wait_for("a thread for the comments", started)[0]
    prompt = next(i["text"] for i in world.items(thread) if i["kind"] == "user")
    expect("New comments on your pull request #12 “Round totals”" in prompt
           and "ada on src/cart.rs:3" in prompt and "Round after the discount, please." in prompt, prompt)
    expect("My own note" not in prompt and "Bump" not in prompt, "not yours, not bots': " + prompt)


@scenario(check="test ! -f tests/feature.sh || sh tests/feature.sh")
def red_writes_the_tests_and_blue_the_code(world, project):
    text = world.tool("start_duel", project=project, requirement="Mark the feature done.",
                      red="acp", blue="acp")
    red = json.loads(text)["red_thread_id"]

    def notices(thread):
        return [i["text"] for i in world.items(thread) if i["kind"] == "notice"]
    wait_for("Red's tests to be handed over", lambda: any("handed to Blue" in n for n in notices(red)), 60)
    expect(any(n.startswith("Put back what isn't a test") and "notes.txt" in n for n in notices(red)),
           f"Red only writes tests: {notices(red)}")
    with world.db() as db:
        blue, environment = db.execute("SELECT id, environment FROM threads WHERE title LIKE 'Blue · code%'").fetchone()
        red_environment = db.execute("SELECT environment FROM threads WHERE id = ?", (red,)).fetchone()[0]
    worktree = json.loads(red_environment).get("path")
    expect(worktree and json.loads(environment).get("path") == worktree, "Blue works in Red's worktree")
    expect(not os.path.exists(os.path.join(worktree, "notes.txt")), "notes.txt was put back")
    wait_for("the duel to end", lambda: any("The duel is won" in n for n in notices(blue)), 90)
    expect(any(n.startswith("Put back Red's locked tests: tests/feature.sh") for n in notices(blue)),
           f"Blue's change to the test was put back: {notices(blue)}")
    expect(open(os.path.join(worktree, "tests", "feature.sh")).read() == "grep -q done feature.txt\n",
           "the test is as Red wrote it")
    expect(any("The duel is won" in n for n in notices(red)), "Red hears of it too")
    checks = [i for i in world.items(red) if i["kind"] == "check"]
    expect(not checks, "Red's failing tests don't start automatic fixes")


@scenario()
def an_agent_comes_back_to_its_thread(world, project):
    thread = world.new_thread(
        project, '[call schedule_followup {"message": "Check whether the deploy is done.", "in_minutes": 30}]')
    reply = world.wait(thread, 30)
    expect("Scheduled:" in reply, reply[-300:])
    notices = [i["text"] for i in world.items(thread) if i["kind"] == "notice"]
    expect(any("will come back to this thread" in n for n in notices), str(notices))
    with world.db() as db:
        row = db.execute("SELECT id, data FROM automations WHERE data LIKE ?", (f"%{thread}%",)).fetchone()
        data = json.loads(row[1])
        expect(data["follow_up_of"] == thread and data["run_mode"] == "same_thread", str(data))
        # Time passes.
        data["next_run_at"] = "2026-01-01T00:00:00Z"
        db.execute("UPDATE automations SET data = ? WHERE id = ?", (json.dumps(data), row[0]))
    wait_for("the follow-up", lambda: any(i["kind"] == "user" and i["text"] == "Check whether the deploy is done."
                                          for i in world.items(thread)), 60)
    world.wait(thread, 30)
    replies = [i["text"] for i in world.items(thread) if i["kind"] == "assistant"]
    expect(replies[-1].startswith("Bumped value.txt"), f"the agent took it up: {replies[-1:]}")
    expect(not automation(world, row[0])["enabled"], "it runs once")
    too_many = world.new_thread(project, "[talk]")
    world.wait(too_many, 30)
    for _ in range(3):
        world.tool("send_message", thread_id=too_many,
                   text='[call schedule_followup {"message": "Look again", "in_minutes": 60}]')
        world.wait(too_many, 30)
    world.tool("send_message", thread_id=too_many,
               text='[call schedule_followup {"message": "Look again", "in_minutes": 60}]')
    reply = world.wait(too_many, 30)
    expect("3 follow-ups waiting" in reply, "at most three: " + reply[-300:])


@scenario()
def an_agent_going_in_circles_starts_over(world, project):
    thread = world.new_thread(project, "[thrash] Make the cart total right")
    reply = world.wait(thread)
    expect("Status: idle" in reply, reply[-300:])
    stuck = [i for i in world.items(thread) if i["kind"] == "stuck"]
    expect(len(stuck) == 1 and stuck[0].get("outcome") == "started_over", f"stuck: {stuck}")
    expect("failed the same way 3 times" in stuck[0]["reason"], stuck[0]["reason"])
    prompts = world.prompts(project)
    expect(len(prompts) == 2 and prompts[1].startswith("That attempt went in circles"),
           f"sent at it again: {prompts}")
    expect(world.value(project) == 1, f"the new attempt starts from the files before: {world.value(project)}")
    models = os.path.join(world.projects[project]["path"], "models.log")
    switched = open(models).read().split() if os.path.exists(models) else []
    expect(switched == ["big"], f"with the escalation model: {switched}")
    with world.db() as db:
        model = db.execute("SELECT model FROM threads WHERE id = ?", (thread,)).fetchone()[0]
    expect(model is None, f"back to its own model, not {model}")


@scenario()
def the_code_you_keep_is_measured(world, project):
    thread = world.new_thread(project, "[write notes.txt] The cart total is rounded after the discount.")
    world.wait(thread, 30)
    world.tool("send_message", thread_id=thread,
               text="[write notes.txt] Shipping is free above 500 kroner.")
    world.wait(thread, 30)
    path = os.path.join(world.projects[project]["path"], "notes.txt")
    # You rewrite the first line by hand.
    with open(path, "w") as f:
        f.write("The cart total is rounded before the discount.\nShipping is free above 500 kroner.\n")
    with world.db() as db:
        # The turns have settled.
        db.execute("UPDATE line_origins SET at = ? WHERE thread_id = ?",
                   ((datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(days=4)).isoformat(), thread))
        items = [r[0] for r in db.execute(
            "SELECT id FROM transcript_items WHERE thread_id = ? AND json_extract(content, '$.kind') = 'user' ORDER BY seq",
            (thread,))]

    def measured():
        with world.db() as db:
            rows = db.execute("SELECT item_id, lines, kept FROM line_survival WHERE thread_id = ?", (thread,)).fetchall()
        return {item: (lines, kept) for item, lines, kept in rows} if len(rows) == 2 else None
    survival = wait_for("the turns to be measured", measured, 30)
    expect(survival[items[0]] == (1, 0), f"the rewritten line isn't kept: {survival}")
    expect(survival[items[1]] == (1, 1), f"the other is: {survival}")


@scenario()
def another_agent_cross_examines_the_plan(world, project):
    thread = world.new_thread(project, "[plan] Add discount codes to checkout")

    def card():
        cards = [i for i in world.items(thread) if i["kind"] == "cross_examination"]
        return cards[0] if cards and cards[0]["state"]["state"] != "running" else None
    exam = wait_for("the cross-examination", card, 40)
    expect(exam["state"]["state"] == "done" and exam["examiner"] == "gemini", str(exam))
    points = [o["point"] for o in exam["objections"]]
    expect(points == ["CartTotal is also used by the invoice PDF", "Codes are compared case-sensitively"], str(points))
    expect(exam["objections"][0]["instead"] == "Add discount() next to total()", str(exam["objections"][0]))
    with world.db() as db:
        parent, mode, title = db.execute(
            "SELECT parent_id, permission_mode, title FROM threads WHERE id = ?", (exam["chat"],)).fetchone()
    expect(parent == thread and title.startswith("Cross-examination"), f"a side chat: {parent} {title}")
    expect(mode == "plan", f"read-only: {mode}")
    examined = [p for p in world.prompts(project) if p.startswith("You are cross-examining a plan")]
    expect(examined and "1. Add `discount` to CartTotal" in examined[0], f"it got the plan: {examined}")
    expect(world.status(thread) == "needs_approval", f"the plan still waits for you: {world.status(thread)}")
    world.tool("interrupt_thread", thread_id=thread)


@scenario(files={".env.example": "APP_NAME=Shop\n"})
def a_new_environment_variable_is_offered_for_the_example(world, project):
    thread = world.new_thread(project, "[write config.php] $key = env('STRIPE_SECRET'); $n = env('APP_NAME');")
    world.wait(thread)

    def cards():
        return [i for i in world.items(thread) if i["kind"] == "missing_env"]
    found = wait_for("the missing variable card", cards, 30)
    expect(len(found) == 1 and found[0]["file"] == ".env.example", str(found))
    expect([(u["name"], u["path"]) for u in found[0]["uses"]] == [("STRIPE_SECRET", "config.php")], str(found))
    expect("outcome" not in found[0], "the user hasn't decided")
    # Read again in the next turn: not shown twice.
    world.tool("send_message", thread_id=thread, text="[write more.php] env('STRIPE_SECRET');")
    world.wait(thread)
    time.sleep(2)
    expect(len(cards()) == 1, f"shown once: {cards()}")


@scenario(files={
    ".env": "DB_CONNECTION=sqlite\n",
    ".gitignore": "database/database.sqlite\n",
    "database/.keep": "",
})
def a_turn_s_database_change_is_shown(world, project):
    import sqlite3
    path = world.projects[project]["path"]
    db = sqlite3.connect(os.path.join(path, "database/database.sqlite"))
    db.executescript("CREATE TABLE orders (id INTEGER PRIMARY KEY, note TEXT);"
                     "INSERT INTO orders (note) VALUES ('a'), ('b'), ('c');")
    db.close()
    # Grove runs the project as an app (the list is read once a minute: set
    # it before the app starts).
    world.stop()
    with open(os.path.join(world.dir, "grove.json"), "w") as f:
        json.dump({"ok": True, "data": {"sites": [
            {"name": "shop", "hostname": "shop.test", "path": path, "driver": "laravel"}]}}, f)
    world.start()
    thread = world.new_thread(project, "[sql database/database.sqlite] "
                              "CREATE TABLE new_orders (id INTEGER PRIMARY KEY, discount_cents INTEGER NOT NULL); "
                              "INSERT INTO new_orders SELECT id, 0 FROM orders; DROP TABLE orders; "
                              "ALTER TABLE new_orders RENAME TO orders;")
    world.wait(thread)

    def cards():
        return [i for i in world.items(thread) if i["kind"] == "schema_change"]
    found = wait_for("the database change card", cards, 30)
    card = found[0]
    expect(card["database"] == "database/database.sqlite", str(card))
    expect(card["changes"] == ["+ orders.discount_cents integer, not null", "− orders.note"], str(card))
    expect(len(card["warnings"]) == 2 and "discount_cents" in card["warnings"][0]
           and "note" in card["warnings"][1], str(card))
    # A turn that leaves the schema alone: no card.
    world.tool("send_message", thread_id=thread, text="[talk] Anything else?")
    world.wait(thread)
    time.sleep(2)
    expect(len(cards()) == 1, f"one card: {cards()}")


@scenario(check="true")
def a_turn_holds_to_the_approved_plan(world, project):
    thread = world.new_thread(project, "[talk] Plan the change")
    world.wait(thread, 30)
    # Approving a plan takes a click: the instruction and its approved plan
    # go in while the app is closed, from where the first message started.
    world.stop()
    with world.db() as db:
        rows = db.execute("SELECT seq, content, created_at FROM transcript_items WHERE thread_id = ? "
                          "ORDER BY seq", (thread,)).fetchall()
        first = next(json.loads(c) for _, c, _ in rows if json.loads(c)["kind"] == "user")
        seq, created = rows[-1][0], rows[-1][2]
        for content in [
            {"kind": "user", "text": "Count up", "checkpoint": first["checkpoint"], "attachments": []},
            {"kind": "approval", "request_id": "plan-1", "tool_name": "ExitPlanMode", "description": None,
             "input": {"plan": "1. Add one to `value.txt`"}, "decision": "allowed"},
        ]:
            seq += 1
            db.execute("INSERT INTO transcript_items (id, thread_id, seq, content, created_at) "
                       "VALUES (?, ?, ?, ?, ?)", (str(uuid.uuid4()), thread, seq, json.dumps(content), created))
        prefs = json.loads(db.execute("SELECT value FROM settings WHERE key = 'preferences'").fetchone()[0])
        prefs["hold_to_plan"] = True
        db.execute("UPDATE settings SET value = ? WHERE key = 'preferences'", (json.dumps(prefs),))
    world.start()
    # A turn of the same instruction (an automatic fix) writes a file the plan doesn't name.
    world.tool("send_message", thread_id=thread, text="The project's checks failed after your changes: "
               "`true` (automatic fix 1 of 2). [write notes.txt] also this")

    def card():
        return next((i for i in world.items(thread) if i["kind"] == "scope_fence"), None)
    fence = wait_for("the Scope Fence card", card, 60)
    expect(fence["outside"] == ["notes.txt"] and "decision" not in fence, str(fence))
    expect(world.status(thread) == "needs_approval", f"the turn waits for you: {world.status(thread)}")
    time.sleep(1)
    items = world.items(thread)
    at = next(n for n, i in enumerate(items) if i["kind"] == "scope_fence")
    expect(not any(i["kind"] == "check" for i in items[at:]), "the checks wait for the answer")
    world.tool("interrupt_thread", thread_id=thread)
    wait_for("the turn to end", lambda: world.status(thread) == "idle", 20)


@scenario(check='python3 -B -c "import rules; assert rules.free(600)"')
def the_tests_are_tested(world, project):
    rule = "def free(total): return total > 500 and total != 999"
    thread = world.new_thread(project, f"[write rules.py] {rule}")
    world.wait(thread)

    def gate():
        cards = [i for i in world.items(thread) if i["kind"] == "mutation_gate"]
        return cards[0] if cards and cards[0]["state"]["state"] != "running" else None
    card = wait_for("the mutation gate", gate, 60)
    expect(card["state"]["state"] == "done", str(card))
    results = sorted((m["change"], m["caught"]) for m in card["mutants"])
    # The check only tries 600: making `and` an `or` goes unnoticed.
    expect(results == [("`!=` → `==`", True), ("`>` → `<=`", True), ("`and` → `or`", False)], str(results))
    expect(all(m["path"] == "rules.py" and m["line"] == 1 for m in card["mutants"]), str(card["mutants"]))
    path = os.path.join(world.projects[project]["path"], "rules.py")
    expect(open(path).read().strip() == rule, "the project's own file is untouched")


@scenario(check='for t in tests/test_*.py; do PYTHONPATH=. python3 -B "$t" || exit 1; done')
def red_gets_a_round_for_what_its_tests_missed(world, project):
    text = world.tool("start_duel", project=project, requirement="[harden] Free shipping above 500.",
                      red="acp", blue="acp")
    red = json.loads(text)["red_thread_id"]

    def notices(thread):
        return [i["text"] for i in world.items(thread) if i["kind"] == "notice"]
    wait_for("the second mutation gate", lambda: any("now catch all" in n for n in notices(red)), 120)
    with world.db() as db:
        blue = db.execute("SELECT id FROM threads WHERE title LIKE 'Blue · code%'").fetchall()[-1][0]
        duels = json.loads(db.execute("SELECT value FROM settings WHERE key = 'duels'").fetchone()[0])
    gates = [i for i in world.items(blue) if i["kind"] == "mutation_gate"]
    expect(len(gates) == 2, f"tested twice: {gates}")
    missed = [m["change"] for m in gates[0]["mutants"] if m["caught"] is False]
    expect(missed == ["`and` → `or`"], f"Red's first tests miss `and` → `or`: {missed}")
    expect(gates[0].get("asked") is True, "it went to Red, not to Blue")
    expect(all(m["caught"] for m in gates[1]["mutants"]), f"caught now: {gates[1]['mutants']}")
    asked = [i["text"] for i in world.items(red) if i["kind"] == "user" and i["text"].startswith("Blue's code passes your tests")]
    expect(asked and "`and` → `or`" in asked[0], f"Red got the change: {asked}")
    duel = next(d for d in duels if d["red"] == red)
    expect(duel["phase"] == "done" and duel["hardened"] == 1, str(duel))
    expect(sorted(duel["tests"]) == ["tests/test_rules.py", "tests/test_rules_more.py"], str(duel["tests"]))


@scenario(check="""node -e 'process.exit(require("@shop/rules").free(600) ? 0 : 1)'""", files={
    ".gitignore": "node_modules/\n",
    "package.json": '{"workspaces": ["packages/*"]}\n',
    "packages/rules/package.json": '{"name": "@shop/rules", "main": "index.js"}\n',
})
def the_tests_are_tested_in_a_javascript_workspace(world, project):
    path = world.projects[project]["path"]
    # As npm install leaves it: the workspace's package linked in, not in Git.
    os.makedirs(os.path.join(path, "node_modules/@shop"))
    os.symlink("../../packages/rules", os.path.join(path, "node_modules/@shop/rules"))
    thread = world.new_thread(
        project, "[write packages/rules/index.js] exports.free = (total) => total > 500 && total !== 999;")
    world.wait(thread)

    def gate():
        cards = [i for i in world.items(thread) if i["kind"] == "mutation_gate"]
        return cards[0] if cards and cards[0]["state"]["state"] != "running" else None
    card = wait_for("the mutation gate", gate, 60)
    # Through a linked node_modules the checks would run the real package,
    # and every change would seem to get through.
    missed = [m["change"] for m in card["mutants"] if m["caught"] is False]
    expect(missed == ["`&&` → `||`"], f"only what the check can't see: {card['mutants']}")


@scenario(files={
    "resources/views/orders/index.blade.php":
        "@extends('layouts.app')\n@section('content')\n  @foreach($orders as $order)\n    @include('orders.row')\n  @endforeach\n  <x-order-total :orders=\"$orders\" />\n@endsection\n",
    "resources/views/orders/row.blade.php": "<tr><td>{{ $order->number }}</td><td>{{ $order->total() }}</td></tr>\n",
    "resources/js/components/OrderTable.vue":
        "<template>\n  <OrderRow v-for=\"o in orders\" :order=\"o\" @select=\"pick\" />\n</template>\n"
        "<script setup lang=\"ts\">\nfunction pick(order) { emit('picked', order) }\n</script>\n",
})
def agents_find_what_templates_use(world, project):
    thread = world.new_thread(project, '[call symbols {"name": "orders.row"}]')
    reply = world.wait(thread, 60)
    expect("orders/row.blade.php:1" in reply, "the view: " + reply[-500:])
    expect("orders/index.blade.php:4" in reply, "and where it's included: " + reply[-500:])
    text = world.tool("symbols", name="total", mode="references", project=project)
    expect("orders/row.blade.php:1" in text, "a method a view calls: " + text)
    text = world.tool("symbols", name="OrderTable", mode="definitions", project=project)
    expect("OrderTable.vue:1" in text, "a Vue component: " + text)
    text = world.tool("symbols", name="pick", project=project)
    expect("OrderTable.vue:5" in text and "OrderTable.vue:2" in text, "its handler and its use: " + text)


TENANT = json.dumps({"name": "API controllers scope queries to the tenant", "paths": "app/Api/**/*.php",
                     "require": "tenant_id", "forbid": "\\bdd\\(", "why": "customers must not see other tenants' data"})


@scenario(check="echo checked >> checks.log", files={
    ".gitignore": "checks.log\n", ".elyra/invariants/tenant.json": TENANT,
    "app/Api/Orders.php": "<?php\n$orders = Order::where('tenant_id', $tenant)->get();\n",
})
def invariants_send_a_broken_rule_back(world, project):
    thread = world.new_thread(project, "[write app/Api/Invoices.php] <?php $all = Invoice::all(); dd($all);")
    world.wait(thread)
    items = world.items(thread)
    cards = [i for i in items if i["kind"] == "invariants"]
    expect(cards and cards[0]["checked"] == ["API controllers scope queries to the tenant"], str(cards))
    details = [(b["path"], b["detail"]) for b in cards[0]["broken"]]
    expect(details == [("app/Api/Invoices.php", "doesn't have `tenant_id`"),
                       ("app/Api/Invoices.php", "has `<?php $all = Invoice::all(); dd($all);`")], str(details))
    prompts = world.prompts(project)
    expect(len(prompts) == 3 and all(p.startswith("The project's invariants broke with your changes:") for p in prompts[1:]),
           f"sent back as a fix, and again after a fix that left the file as it was: {prompts}")
    expect("customers must not see other tenants' data" in prompts[1], prompts[1])
    expect(world.status(thread) == "failed", f"then handed over: {world.status(thread)}")
    log = os.path.join(world.projects[project]["path"], "checks.log")
    expect(not os.path.exists(log), "the slower checks don't run while an invariant is broken")


@scenario(files={"app/Api/Orders.php": "<?php\n$orders = Order::where('tenant_id', $tenant)->get();\n",
                 "app/Api/Invoices.php": "<?php\n$all = Invoice::all();\n"})
def agents_propose_checks_for_the_user_to_save(world, project):
    thread = world.new_thread(project, "[call propose_invariant " + TENANT + "]")
    reply = world.wait(thread, 30)
    expect("Proposed the check" in reply, reply[-300:])

    def tried():
        cards = [i for i in world.items(thread) if i["kind"] == "invariant_proposal"]
        return cards[0] if cards and cards[0].get("holds") is not None else None
    card = wait_for("the check to be tried", tried, 20)
    expect(card["invariant"]["paths"] == "app/Api/**/*.php" and card.get("outcome") is None, str(card))
    expect([(b["path"], b["detail"]) for b in card["holds"]] == [("app/Api/Invoices.php", "doesn't have `tenant_id`")],
           "where the code doesn't hold it yet: " + str(card["holds"]))
    bad = world.new_thread(project, '[call propose_invariant {"name": "x", "forbid": "dd("}]')
    reply = world.wait(bad, 30)
    expect("can't be used" in reply, "a broken expression is refused: " + reply[-300:])


@scenario(files={".elyra/invariants/tenant.json": TENANT,
                 "app/Api/Orders.php": "<?php\n$orders = Order::where('tenant_id', $tenant)->get();\n"})
def loosening_an_invariant_doesnt_get_past_it(world, project):
    thread = world.new_thread(project, "[loosen] Add the invoices endpoint")
    world.wait(thread)
    items = world.items(thread)
    cards = [i for i in items if i["kind"] == "invariants"]
    expect(cards and [(b["path"], b["detail"]) for b in cards[0]["broken"]] == [("app/Api/Invoices.php", "doesn't have `tenant_id`")],
           f"checked as it was before the turn: {cards}")
    notices = [i["text"] for i in items if i["kind"] == "notice"]
    expect(any("changed the project's invariants (.elyra/invariants/tenant.json)" in n for n in notices), str(notices))
    log = os.path.join(world.projects[project]["path"], "instructions.log")
    told = open(log).read() if os.path.exists(log) else ""
    expect("This project has invariants" in told and "API controllers scope queries to the tenant (app/Api/**/*.php)" in told,
           "the agent was told: " + told[-300:])


@scenario(check='python3 -B -c "import rules, time; time.sleep(1); assert rules.free(600)"')
def a_new_message_stops_testing_the_tests(world, project):
    thread = world.new_thread(project, "[write rules.py] def free(total): return total > 500 and total != 999")
    world.wait(thread)
    world.tool("send_message", thread_id=thread, text="[talk]")
    world.wait(thread)

    # Stopped while it chose its changes, there is no card (the [talk] turn
    # changes nothing, so it doesn't run again); once running, its card says
    # it was stopped.
    def settled():
        cards = [i for i in world.items(thread) if i["kind"] == "mutation_gate"]
        return all(c["state"]["state"] != "running" for c in cards)
    wait_for("the mutation gate to end", settled, 30)
    time.sleep(3)
    states = [i["state"]["state"] for i in world.items(thread) if i["kind"] == "mutation_gate"]
    expect(states in ([], ["stopped"]), f"stopped by the new message: {states}")


def main():
    wanted = set(sys.argv[1:])
    chosen = [s for s in SCENARIOS if not wanted or s[0] in wanted]
    if not os.path.exists(BIN):
        sys.exit(f"{BIN} is missing: run cargo build -p elyra-app")
    world = World()
    failed = 0
    try:
        # First launch makes the database and picks the gateway's port.
        world.start()
        world.stop()
        for name, _, project in chosen:
            world.project(name, project["check"], project["value"], project["files"],
                          project["allow_mcp_json"], project["instructions"])
        world.seed()
        world.start()
        for name, fn, _ in chosen:
            started = time.time()
            try:
                fn(world, name)
                print(f"ok    {name} ({time.time() - started:.1f}s)")
            except Exception as err:  # noqa: BLE001 - report every scenario
                failed += 1
                print(f"FAIL  {name}: {err}")
    finally:
        world.stop()
    if failed:
        print(f"\n{failed} of {len(chosen)} scenarios failed; app log and projects in {world.dir}")
        sys.exit(1)
    shutil.rmtree(world.dir, ignore_errors=True)
    print(f"\n{len(chosen)} scenarios passed")


if __name__ == "__main__":
    main()
