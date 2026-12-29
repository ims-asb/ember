#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""A tiny fake model server, so real AI tools can run a whole turn with no account.

Speaks enough of the Anthropic, OpenAI (chat and responses) and Gemini APIs.
Each turn asks the tool to run one harmless shell command (so tool hooks fire),
then answers "done".
"""

import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SHELL_TOOLS = ("Bash", "bash", "shell", "powershell", "exec_command", "shell_command",
               "run_shell_command", "terminal", "execute_command", "run_commands")
COMMAND = "echo ember-real-tool-test"


def pick_tool(tools, finishing=False):
    """(name, arguments) for the first shell tool offered, or None."""
    found = {}
    for t in tools or []:
        fn = t.get("function", t)
        name = fn.get("name")
        if name:
            found[name] = fn.get("parameters") or fn.get("input_schema") or fn.get("parametersJsonSchema") or {}
    # Cline keeps asking until it gets its "I'm finished" call.
    if finishing:
        if "submit_and_exit" not in found:
            return None
        schema = found["submit_and_exit"]
        return "submit_and_exit", {k: True if schema.get("properties", {}).get(k, {}).get("type") == "boolean" else "done"
                                   for k in schema.get("required", [])}
    for name in SHELL_TOOLS:
        if name not in found:
            continue
        schema = found[name]
        props = schema.get("properties", {})
        args = {}
        for key in schema.get("required", list(props)) or ["command"]:
            kind = str(props.get(key, {}).get("type", "string")).lower()
            if key in ("command", "cmd"):
                args[key] = ["bash", "-lc", COMMAND] if kind == "array" else COMMAND
            elif key == "commands":
                args[key] = [COMMAND]
            elif kind == "boolean":
                args[key] = False
            elif kind in ("number", "integer"):
                args[key] = 10000
            else:
                args[key] = "test"
        return name, args
    return None


class Handler(BaseHTTPRequestHandler):
    quiet = False

    def log_message(self, *a):
        pass

    def send_json(self, value):
        body = json.dumps(value).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def send_sse(self, events, done=False):
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("connection", "close")
        self.end_headers()
        for name, data in events:
            head = f"event: {name}\n" if name else ""
            self.wfile.write(f"{head}data: {json.dumps(data)}\n\n".encode())
        if done:
            self.wfile.write(b"data: [DONE]\n\n")
        self.close_connection = True

    def do_GET(self):
        self.send_json({"object": "list", "data": [{"id": "mock-model", "object": "model"}], "models": []})

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        if self.headers.get("content-encoding") == "gzip":
            import gzip
            raw = gzip.decompress(raw)
        try:
            req = json.loads(raw or b"{}")
        except ValueError:
            req = {}
        path = self.path.split("?")[0]
        if not self.quiet:
            print(f"POST {path}", file=sys.stderr, flush=True)
        if path.endswith("/count_tokens"):
            self.send_json({"input_tokens": 10})
        elif path.endswith("/messages"):
            self.anthropic(req)
        elif path.endswith("/chat/completions"):
            self.chat(req)
        elif path.endswith("/responses"):
            self.openai_responses(req)
        elif "generateContent" in path or "streamGenerateContent" in path:
            self.gemini(req, "stream" in path)
        else:
            self.send_json({})

    def anthropic(self, req):
        last = (req.get("messages") or [{}])[-1].get("content")
        ran = isinstance(last, list) and any(b.get("type") == "tool_result" for b in last)
        tool = None if ran else pick_tool(req.get("tools"))
        if tool:
            block = {"type": "tool_use", "id": "toolu_mock1", "name": tool[0], "input": {}}
            delta = {"type": "input_json_delta", "partial_json": json.dumps(tool[1])}
            stop = "tool_use"
        else:
            block = {"type": "text", "text": ""}
            delta = {"type": "text_delta", "text": "done"}
            stop = "end_turn"
        msg = {"id": "msg_mock", "type": "message", "role": "assistant", "model": req.get("model", "mock"),
               "content": [], "stop_reason": None, "stop_sequence": None,
               "usage": {"input_tokens": 10, "output_tokens": 1}}
        if not req.get("stream"):
            full = {"type": "tool_use", "id": "toolu_mock1", "name": tool[0], "input": tool[1]} if tool else {"type": "text", "text": "done"}
            self.send_json({**msg, "content": [full], "stop_reason": stop})
            return
        self.send_sse([(e["type"], e) for e in (
            {"type": "message_start", "message": msg},
            {"type": "content_block_start", "index": 0, "content_block": block},
            {"type": "content_block_delta", "index": 0, "delta": delta},
            {"type": "content_block_stop", "index": 0},
            {"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": None}, "usage": {"output_tokens": 5}},
            {"type": "message_stop"},
        )])

    def chat(self, req):
        ran = (req.get("messages") or [{}])[-1].get("role") == "tool"
        tool = pick_tool(req.get("tools"), ran)
        if tool:
            message = {"role": "assistant", "content": None, "tool_calls": [
                {"index": 0, "id": "call_mock1", "type": "function",
                 "function": {"name": tool[0], "arguments": json.dumps(tool[1])}}]}
            finish = "tool_calls"
        else:
            message = {"role": "assistant", "content": "done"}
            finish = "stop"
        usage = {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
        base = {"id": "chatcmpl-mock", "created": 1, "model": req.get("model", "mock-model")}
        if not req.get("stream"):
            self.send_json({**base, "object": "chat.completion", "usage": usage,
                            "choices": [{"index": 0, "message": message, "finish_reason": finish}]})
            return
        chunk = {**base, "object": "chat.completion.chunk"}
        self.send_sse([
            (None, {**chunk, "choices": [{"index": 0, "delta": message, "finish_reason": None}]}),
            (None, {**chunk, "choices": [{"index": 0, "delta": {}, "finish_reason": finish}], "usage": usage}),
        ], done=True)

    def openai_responses(self, req):
        items = req.get("input") if isinstance(req.get("input"), list) else []
        ran = bool(items) and str(items[-1].get("type", "")).endswith("_output")
        tool = None if ran else pick_tool(req.get("tools"))
        if tool:
            item = {"type": "function_call", "id": "fc_mock1", "call_id": "call_mock1",
                    "name": tool[0], "arguments": json.dumps(tool[1]), "status": "completed"}
        else:
            item = {"type": "message", "id": "msg_mock", "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "text": "done", "annotations": []}]}
        usage = {"input_tokens": 10, "input_tokens_details": {"cached_tokens": 0}, "output_tokens": 5,
                 "output_tokens_details": {"reasoning_tokens": 0}, "total_tokens": 15}
        resp = {"id": "resp_mock", "object": "response", "created_at": 1, "status": "completed",
                "model": req.get("model", "mock-model"), "output": [item], "usage": usage}
        if not req.get("stream"):
            self.send_json(resp)
            return
        self.send_sse([(e["type"], e) for e in (
            {"type": "response.created", "response": {**resp, "status": "in_progress", "output": []}},
            {"type": "response.output_item.added", "output_index": 0, "item": item},
            {"type": "response.output_item.done", "output_index": 0, "item": item},
            {"type": "response.completed", "response": resp},
        )])

    def gemini(self, req, stream):
        contents = req.get("contents") or [{}]
        ran = any("functionResponse" in p for p in contents[-1].get("parts", []))
        decls = [d for t in req.get("tools") or [] for d in t.get("functionDeclarations", [])]
        tool = None if ran else pick_tool(decls)
        if tool:
            part = {"functionCall": {"name": tool[0], "args": tool[1]}}
        else:
            part = {"text": "done"}
        # Gemini CLI also asks for small JSON side answers (routing, next speaker).
        if (req.get("generationConfig") or {}).get("responseMimeType") == "application/json":
            part = {"text": json.dumps({"next_speaker": "user", "reasoning": "done",
                                        "model_choice": "flash", "complexity_score": 1})}
        resp = {"candidates": [{"content": {"role": "model", "parts": [part]}, "finishReason": "STOP", "index": 0}],
                "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 5, "totalTokenCount": 15}}
        if stream:
            self.send_sse([(None, resp)])
        else:
            self.send_json(resp)


if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8399
    ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
