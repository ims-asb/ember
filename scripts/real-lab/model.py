# SPDX-License-Identifier: AGPL-3.0-only
"""A fake model that works for exactly as long as the script says.

Every prompt the lab types carries a tag, like `[p3]`. The tag names a plan: a list of
steps, each "think this long, then do that". The model finds the last tag in the
conversation and counts the tool results since, so it needs no memory of its own, and
queued prompts, interrupts and restarts all land on the right step.

What it saw and when goes to a log, which is where the true "AI is working" time
comes from. The request shapes are the ones `../real-tools/mock_llm.py` answers.
"""
import itertools
import json
import re
import socket
import sys
import threading
import time
from http.server import ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "real-tools"))
from mock_llm import Handler, pick_tool  # noqa: E402

TAG = re.compile(r"\[([ps]\d+)\]")
QUESTION = "Which colour should the button be?"
CHOICES = ("Red", "Blue")
GROUPS = {}
# Different words each time, because Gemini CLI stops an answer that repeats itself.
WORDS = (f"{a}{b}{n}" for n in itertools.count() for a in "bdfgklmnprst" for b in ("ab", "eck", "il", "ot", "un"))
# Requests a tool makes for itself, which nobody waits for (Qwen Code guesses your next prompt).
SIDE = re.compile(r"^\[SUGGESTION MODE")


def tools_of(req):
    """{name: schema} for every tool the request offers."""
    found = {}
    for t in req.get("tools") or []:
        # Codex groups some tools: the call then has to say which group it means.
        group = t.get("name") if t.get("type") == "namespace" else None
        for d in t.get("tools") or t.get("functionDeclarations") or [t.get("function", t)]:
            if d.get("name"):
                if group:
                    GROUPS[d["name"]] = group
                found[d["name"]] = d.get("parameters") or d.get("input_schema") or d.get("parametersJsonSchema") or {}
    return found


def text_of(content):
    if isinstance(content, str):
        return content
    if isinstance(content, dict):
        return text_of(content.get("content") or content.get("text") or "")
    return "\n".join(text_of(c) for c in content or [])


def items(req):
    """The conversation as [("user" | "ai" | "result", text)], whatever the API."""
    out = []
    for m in req.get("messages") or req.get("contents") or req.get("input") or []:
        if isinstance(m, str):
            out.append(("user", m))
            continue
        kind, role = str(m.get("type", "")), m.get("role")
        if kind.endswith("_output") or role == "tool":
            out.append(("result", text_of(m.get("output") or m.get("content"))))
            continue
        if kind.endswith("_call"):
            continue
        who = "ai" if role in ("assistant", "model") else "user" if role == "user" else None
        if not who:
            continue
        parts = m.get("parts") or m.get("content") or []
        for p in [{"text": parts}] if isinstance(parts, str) else parts:
            if p.get("type") == "tool_result" or "functionResponse" in p:
                out.append(("result", text_of(p.get("content") or "")))
            elif p.get("text"):
                out.append((who, p["text"]))
    return out


def last_user(req):
    return next((text for who, text in reversed(items(req)) if who == "user"), "")


def where(req):
    """(tag, tool results since it, whether its last answer was already given)."""
    tag, step, said = None, 0, 0
    for who, text in items(req):
        # What a background agent reports back quotes its tag, but nobody typed that.
        found = TAG.findall(text) if who == "user" and "Finished s" not in text else []
        if found and found[-1] != tag:
            tag, step, said = found[-1], 0, 0
        elif who == "result":
            step += 1
        elif who == "ai" and tag and f"Finished {tag}." in text:
            said += 1
    return tag, step, said


def fill(schema, **known):
    """Arguments for a tool: what we know, and something harmless for the rest it insists on."""
    props = schema.get("properties", {})
    args = {k: v for k, v in known.items() if k in props}
    for key in schema.get("required", []):
        if key not in args:
            kind = str(props.get(key, {}).get("type", "string")).lower()
            args[key] = False if kind == "boolean" else 10000 if kind in ("number", "integer") else "test"
    return args


def call(do, tools):
    """(tool name, arguments) that make this AI tool do `do`."""
    what = do["do"]
    if what in ("shell", "permit", "background"):
        # `sleep` is allowed up front, `python3` is what the tool has to ask about.
        # Qwen Code turns down a bare `sleep` unless a comment says it is meant.
        # The number is there because Gemini CLI stops when it sees the same command again and again.
        run = f"sleep {do['secs']} # intentional-sleep: build {next(BUILDS)}" if what != "permit" else f"python3 -c 'import time; time.sleep({do['secs']})'"
        if what == "background" and do.get("shell_job"):
            run = f"(sleep {do['secs']}; echo built) > build.log 2>&1 &"
        name, args = pick_tool([{"name": n, "parameters": s} for n, s in tools.items()]) or (None, None)
        if not name:
            return None
        for key in ("command", "cmd"):
            if key in args:
                args[key] = run
        if "commands" in args:
            args["commands"] = [run]
        props = tools[name].get("properties", {})
        if "timeout" in args:
            args["timeout"] = 600000
        if "yield_time_ms" in props:
            args["yield_time_ms"] = 600000 if what != "background" else 1000
        if "description" in args:
            args["description"] = "Run the build"
        if "initial_wait" in props and what != "background":
            args["initial_wait"] = 600
        if what == "background" and not do.get("shell_job"):
            for key, value in (("run_in_background", True), ("is_background", True), ("background", True), ("mode", "async")):
                if key in props:
                    args[key] = value
        return name, args
    if what == "agent":
        prompt = f"Look through the tests. [{do['tag']}]"
        for name in ("Agent", "Task", "task", "agent", "invoke_agent", "delegate_task", "spawn_agent"):
            if name in tools:
                kinds = tools[name].get("properties", {}).get("subagent_type", {}).get("enum") or ["general"]
                kind = {"Agent": "general-purpose", "agent": "general-purpose"}.get(name, kinds[0])
                return name, fill(tools[name], prompt=prompt, message=prompt, goal=prompt, description="Look through the tests",
                                  name="looker", agent_name="generalist", agent_type="general-purpose", subagent_type=kind,
                                  run_in_background=bool(do.get("background")), background=bool(do.get("background")),
                                  mode="background" if do.get("background") else "sync")
        return None
    if what == "ask":
        options = [{"label": c, "description": c} for c in CHOICES]
        long = {"question": QUESTION, "header": "Colour", "options": options, "multiSelect": False, "id": "colour",
                "type": "choice"}
        for name in ("AskUserQuestion", "ask_user_question", "question", "request_user_input", "ask_user", "ask_question", "clarify"):
            if name in tools:
                props = tools[name].get("properties", {})
                if "requestedSchema" in props:
                    field = {"type": "string", "title": "Colour", "enum": list(CHOICES)}
                    return name, {"message": QUESTION, "requestedSchema": {"properties": {"colour": field}, "required": ["colour"]}}
                if "questions" in props:
                    return name, fill(tools[name], questions=[long])
                return name, fill(tools[name], question=QUESTION, choices=list(CHOICES), options=list(CHOICES),
                                  allow_freeform=True)
        return None
    raise ValueError(what)


BUILDS = itertools.count(1)


class LabHandler(Handler):
    """Answers like `mock_llm`, but follows the plan and takes its time."""

    quiet = True

    def note(self, **what):
        self.server.note(**what)

    def gone(self):
        """Did the tool hang up (Esc, or it was killed)?"""
        try:
            return self.connection.recv(1, socket.MSG_PEEK | socket.MSG_DONTWAIT) == b""
        except BlockingIOError:
            return False
        except OSError:
            return True

    def decide(self, req):
        """Look up the step. Returns (plan tag, step number, step)."""
        tools = tools_of(req)
        tag, step, said = where(req)
        plan = self.server.plans.get(tag)
        shell = pick_tool([{"name": n, "parameters": s} for n, s in tools.items()])
        if not plan or not shell and tag[0] == "p" or SIDE.search(last_user(req)):
            return None, 0, {"think": 0, "do": "say", "text": "Colours and buttons"}, tools
        if tag[0] == "s" and not shell:
            # A subagent without a shell just thinks for as long as the whole plan takes.
            return tag, step, {"think": sum(d["think"] + d.get("secs", 0) for d in plan), "do": "say"}, tools
        if said:
            return tag, step, {"think": plan[-1].get("wake", 5), "do": "say", "again": True}, tools
        return tag, step, plan[min(step, len(plan) - 1)], tools

    def answer(self, req):
        """The step as (seconds to think, text, tool call or None), logged."""
        tag, step, do, tools = self.decide(req)
        if "submit_and_exit" in tools and do["do"] == "say" and tag:
            sent = pick_tool([{"name": n, "parameters": s} for n, s in tools.items()], True)
        elif "complete_task" in tools and do["do"] == "say" and tag:
            sent = "complete_task", {"result": {"response": f"Finished {tag}."}}
        else:
            sent = None if do["do"] == "say" else call(do, tools)
        if do["do"] != "say" and not sent:
            self.note(ev="cannot", plan=tag, step=step, do=do["do"], tools=sorted(tools))
        text = do.get("text") or (f"Finished {tag}." if not sent or do["do"] == "say" else "")
        self.now = dict(plan=tag, step=step, do=do["do"], again=do.get("again", False), call=sent and sent[0], secs=do.get("secs"))
        return do["think"], text, sent

    def think(self, secs, tick):
        """Wait `secs`, streaming a word a second like a model would. False if the tool hung up."""
        if self.now["plan"]:
            self.note(ev="think", **self.now)
        end = time.time() + secs
        while (left := end - time.time()) > 0:
            time.sleep(min(1, left))
            if self.gone():
                self.note(ev="cut", **self.now)
                self.close_connection = True
                return False
            tick(next(WORDS) + " ")
        return True

    def sent(self):
        if self.now["plan"]:
            self.note(ev="sent", **self.now)

    def start_sse(self):
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("connection", "close")
        self.end_headers()
        self.close_connection = True

    def event(self, data, name=None):
        head = f"event: {name}\n" if name else ""
        try:
            self.wfile.write(f"{head}data: {json.dumps(data)}\n\n".encode())
            self.wfile.flush()
        except OSError:
            pass

    def do_POST(self):
        try:
            super().do_POST()
        except (BrokenPipeError, ConnectionResetError):
            pass

    def call_id(self):
        return f"call{next(self.server.ids)}"

    # One method per API. Each streams the thinking as text, then the call or the last words.

    def anthropic(self, req):
        secs, text, tool = self.answer(req)
        usage = {"input_tokens": 10, "output_tokens": 5}
        msg = {"id": "msg_" + self.call_id(), "type": "message", "role": "assistant", "model": req.get("model", "mock"),
               "content": [], "stop_reason": None, "stop_sequence": None, "usage": usage}
        stop = "tool_use" if tool else "end_turn"
        block = tool and {"type": "tool_use", "id": "toolu_" + self.call_id(), "name": tool[0], "input": tool[1]}
        if not req.get("stream"):
            if self.think(secs, lambda w: None):
                self.send_json({**msg, "content": [block or {"type": "text", "text": text}], "stop_reason": stop})
                self.sent()
            return
        self.start_sse()

        def send(kind, **more):
            self.event({"type": kind, **more}, kind)
        say = lambda w: send("content_block_delta", index=0, delta={"type": "text_delta", "text": w})
        send("message_start", message=msg)
        send("content_block_start", index=0, content_block={"type": "text", "text": ""})
        if not self.think(secs, say):
            return
        say(text or "ok")
        send("content_block_stop", index=0)
        if tool:
            send("content_block_start", index=1, content_block={**block, "input": {}})
            send("content_block_delta", index=1, delta={"type": "input_json_delta", "partial_json": json.dumps(tool[1])})
            send("content_block_stop", index=1)
        send("message_delta", delta={"stop_reason": stop, "stop_sequence": None}, usage={"output_tokens": 5})
        send("message_stop")
        self.sent()

    def chat(self, req):
        secs, text, tool = self.answer(req)
        calls = tool and [{"index": 0, "id": self.call_id(), "type": "function",
                           "function": {"name": tool[0], "arguments": json.dumps(tool[1])}}]
        finish = "tool_calls" if tool else "stop"
        usage = {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
        base = {"id": "chatcmpl-" + self.call_id(), "created": int(time.time()), "model": req.get("model", "mock-model")}
        if not req.get("stream"):
            if self.think(secs, lambda w: None):
                message = {"role": "assistant", "content": text or None, **({"tool_calls": calls} if calls else {})}
                self.send_json({**base, "object": "chat.completion", "usage": usage,
                                "choices": [{"index": 0, "message": message, "finish_reason": finish}]})
                self.sent()
            return
        self.start_sse()

        def send(delta, reason=None, **more):
            self.event({**base, "object": "chat.completion.chunk", **more,
                        "choices": [{"index": 0, "delta": delta, "finish_reason": reason}]})
        send({"role": "assistant", "content": ""})
        if not self.think(secs, lambda w: send({"content": w})):
            return
        send({"tool_calls": calls} if calls else {"content": text})
        send({}, finish, usage=usage)
        self.wfile.write(b"data: [DONE]\n\n")
        self.sent()

    def openai_responses(self, req):
        secs, text, tool = self.answer(req)
        usage = {"input_tokens": 10, "input_tokens_details": {"cached_tokens": 0}, "output_tokens": 5,
                 "output_tokens_details": {"reasoning_tokens": 0}, "total_tokens": 15}
        mid = "msg_" + self.call_id()
        resp = {"id": "resp_" + self.call_id(), "object": "response", "created_at": int(time.time()), "status": "completed",
                "model": req.get("model", "mock-model"), "output": [], "usage": usage}
        self.start_sse()

        def send(kind, **more):
            self.event({"type": kind, **more}, kind)
        send("response.created", response={**resp, "status": "in_progress"})
        item = {"type": "message", "id": mid, "role": "assistant", "status": "in_progress", "content": []}
        send("response.output_item.added", output_index=0, item=item)
        send("response.content_part.added", item_id=mid, output_index=0, content_index=0,
             part={"type": "output_text", "text": "", "annotations": []})
        said = []

        def say(word):
            said.append(word)
            send("response.output_text.delta", item_id=mid, output_index=0, content_index=0, delta=word)
        if not self.think(secs, say):
            return
        say(text or "ok")
        out = [{**item, "status": "completed", "content": [{"type": "output_text", "text": "".join(said), "annotations": []}]}]
        send("response.output_item.done", output_index=0, item=out[0])
        if tool:
            out.append({"type": "function_call", "id": "fc_" + self.call_id(), "call_id": self.call_id(),
                        "name": tool[0], "arguments": json.dumps(tool[1]), "status": "completed",
                        **({"namespace": GROUPS[tool[0]]} if tool[0] in GROUPS else {})})
            send("response.output_item.added", output_index=1, item=out[1])
            send("response.output_item.done", output_index=1, item=out[1])
        send("response.completed", response={**resp, "output": out})
        self.sent()

    def gemini(self, req, stream):
        # Small JSON side answers (routing, next speaker) are not part of the work.
        if (req.get("generationConfig") or {}).get("responseMimeType") == "application/json":
            return super().gemini(req, stream)
        secs, text, tool = self.answer(req)

        def chunk(part, **more):
            return {"candidates": [{"content": {"role": "model", "parts": [part]}, "index": 0, **more}],
                    "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 5, "totalTokenCount": 15}}
        last = {"functionCall": {"name": tool[0], "args": tool[1]}} if tool else {"text": text}
        if not stream:
            if self.think(secs, lambda w: None):
                self.send_json(chunk(last, finishReason="STOP"))
                self.sent()
            return
        self.start_sse()
        if self.think(secs, lambda w: self.event(chunk({"text": w}))):
            self.event(chunk(last, finishReason="STOP"))
            self.sent()


class Model(ThreadingHTTPServer):
    """One per session. `plans` can be added to while it runs."""

    daemon_threads = True

    def __init__(self, log):
        super().__init__(("127.0.0.1", 0), LabHandler)
        self.plans, self.lock = {}, threading.Lock()
        self.ids = iter(range(1, 10**9))
        self.log = open(log, "a", encoding="utf-8")
        self.url = f"http://127.0.0.1:{self.server_port}"
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def handle_error(self, request, client_address):
        with self.lock:
            import traceback
            self.log.write(json.dumps({"t": time.time(), "ev": "error", "what": traceback.format_exc()[-600:]}) + "\n")
            self.log.flush()

    def note(self, **what):
        with self.lock:
            self.log.write(json.dumps({"t": round(time.time(), 2), **what}) + "\n")
            self.log.flush()
