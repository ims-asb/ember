# SPDX-License-Identifier: AGPL-3.0-only
"""What each AI tool really sends when something happens.

The shapes were recorded from the real programs, driven by a fake model:
Claude Code 2.1.357, Codex 0.180.0, Copilot CLI 1.0.129, Gemini CLI 0.74.1,
Qwen Code 0.31.0, opencode 1.19.6, Kilo 7.11.3 and Cline CLI 3.0.77.
Only the texts, ids and times are filled in here. Where a tool sends nothing
(killing it, for one), nothing is sent here either.

Cursor and Antigravity need a sign-in, so theirs come from their documentation
(cursor.com/docs/hooks, antigravity.google/docs/hooks) and were never seen for real.

Each method returns what to deliver at that moment: ("hook", payload) for a
tool's hook, ("plugin", ...) for the opencode and Kilo plugin, or a line that
is written to the tool's own session file.
"""
import json
import time


def iso(t):
    return time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(t)) + ".500Z"


QUESTION = "Which one should I use?"


def killed(self, t):
    """`kill -9`, a crash or a power cut. No tool can send anything then."""
    return [("killed",)]


class Claude:
    name, setup, log = "claude-code", "claude-code", None

    def __init__(self, sid, cwd, home):
        transcript = home / ".claude" / "projects" / "p" / f"{sid}.jsonl"
        self.base = {"session_id": sid, "cwd": str(cwd), "transcript_path": str(transcript)}

    def hook(self, event, **fields):
        return [("hook", {**self.base, "hook_event_name": event, **fields})]

    def prompt(self, t, text):
        return self.hook("UserPromptSubmit", prompt=text)

    def stop(self, t):
        return self.hook("Stop", session_crons=[])

    def tool(self, t):
        return self.hook("PostToolUse", tool_name="Bash", tool_input={}, tool_response={}, duration_ms=900)

    def ask(self, t):
        return self.hook("PermissionRequest", tool_name="AskUserQuestion", tool_input={})

    def answer(self, t, text):
        return self.hook("PostToolUse", tool_name="AskUserQuestion", tool_input={},
                         tool_response={"answers": {QUESTION: text}})

    def interrupt(self, t):
        return self.hook("Interrupt", reason="stop", source="user")

    def background_done(self, t):
        note = ("<task-notification>\n<task-id>b1</task-id>\n<status>completed</status>\n<summary>Background "
                "command \"build\" completed (exit code 0)</summary>\n</task-notification>")
        return self.prompt(t, note)

    def wants_permission(self, t):
        return self.hook("PermissionRequest", tool_name="Bash", tool_input={})

    def allowed_tool_done(self, t, ran):
        return self.hook("PostToolUse", tool_name="Bash", tool_input={}, tool_response={}, duration_ms=ran * 1000)

    def terminal_closed(self, t):
        return self.hook("SessionEnd", reason="other")


class Copilot:
    name, setup = "copilot", "copilot"

    def __init__(self, sid, cwd, home):
        self.sid, self.cwd = sid, str(cwd)
        self.log = home / ".copilot" / "session-state" / sid / "events.jsonl"

    def hook(self, event, **fields):
        return [("hook", {"hook_event_name": event, "session_id": self.sid, "cwd": self.cwd, **fields})]

    def prompt(self, t, text):
        return self.hook("UserPromptSubmit", prompt=text)

    def stop(self, t):
        return self.hook("Stop", stop_reason="end_turn")

    def tool(self, t):
        return self.hook("PostToolUse", tool_name="Bash", tool_input={}, tool_result={})

    def ask(self, t):
        return [("hook", {"hook_event_name": "Notification", "sessionId": self.sid, "cwd": self.cwd,
                          "message": "Information requested", "notification_type": "elicitation_dialog"})]

    def answer(self, t, text):
        return self.hook("PostToolUse", tool_name="AskUserQuestion", tool_input={},
                         tool_result={"result_type": "success", "text_result_for_llm": f"User responded: {text}"})

    def interrupt(self, t):
        return [("line", {"type": "abort", "data": {"reason": "user_initiated"}, "timestamp": iso(t)})]

    def terminal_closed(self, t):
        return self.hook("SessionEnd", reason="other")

    def subagent(self, t, text):
        return self.hook("UserPromptSubmit", prompt=text, agent_id="a1", agent_type="general-purpose")

    def subagent_done(self, t):
        return self.hook("Stop", agent_id="a1", agent_type="general-purpose", stop_reason="end_turn")

    def background_done(self, t):
        return self.prompt(t, "<system_notification>\nAgent \"hi\" (general-purpose) has finished processing "
                              "and is now idle.\n</system_notification>")


class Gemini:
    name, setup = "gemini", "gemini"

    def __init__(self, sid, cwd, home):
        self.log = home / ".gemini" / "tmp" / "p" / "chats" / f"session-{sid}.jsonl"
        self.base = {"session_id": sid, "cwd": str(cwd), "transcript_path": str(self.log)}

    def hook(self, event, **fields):
        return [("hook", {**self.base, "hook_event_name": event, **fields})]

    def prompt(self, t, text):
        return self.hook("BeforeAgent", prompt=text)

    def stop(self, t):
        return self.hook("AfterAgent", prompt="", prompt_response="done")

    def tool(self, t):
        return self.hook("AfterTool", tool_name="run_shell_command", tool_response={"llmContent": "ok"})

    def ask(self, t):
        return self.hook("Notification", notification_type="ToolPermission", message="Tool requires confirmation",
                         details={"type": "ask_user", "title": "Ask User"})

    def answer(self, t, text):
        return self.hook("AfterTool", tool_name="ask_user",
                         tool_response={"llmContent": json.dumps({"answers": {"0": text}})})

    def interrupt(self, t):
        return [("line", {"id": "x", "timestamp": iso(t), "type": "info", "content": "Request cancelled."})]

    def terminal_closed(self, t):
        return self.hook("SessionEnd", reason="exit")


class Qwen:
    name, setup, log = "qwen", "qwen", None

    def __init__(self, sid, cwd, home):
        self.base = {"session_id": sid, "cwd": str(cwd)}

    def hook(self, event, **fields):
        return [("hook", {**self.base, "hook_event_name": event, **fields})]

    def idle(self):
        return self.hook("Notification", message="Qwen Code is waiting for your input", notification_type="idle_prompt")

    def prompt(self, t, text):
        return self.hook("UserPromptSubmit", prompt=text, submitted_prompt=text)

    def stop(self, t):
        return self.hook("Stop", background_tasks=[], crons=[]) + self.idle()

    def tool(self, t):
        return self.hook("PostToolUse", tool_name="run_shell_command", tool_response={"llmContent": "ok"})

    def ask(self, t):
        return self.hook("Notification", message="Qwen Code needs your permission to use ask_user_question",
                         notification_type="permission_prompt")

    def answer(self, t, text):
        said = f"User has provided the following answers:\n\n**Pick**: {text}"
        return self.hook("PostToolUse", tool_name="ask_user_question", tool_response={"llmContent": said})

    def interrupt(self, t):
        return self.idle()

    def wants_permission(self, t):
        return self.hook("Notification", message="Qwen Code needs your permission to use run_shell_command",
                         notification_type="permission_prompt")

    def allowed_tool_done(self, t, ran):
        return self.hook("PostToolUse", tool_name="run_shell_command", tool_response={"llmContent": "ok"},
                         duration_ms=ran * 1000)

    def terminal_closed(self, t):
        return self.hook("SessionEnd", reason="other")


class Opencode:
    name, setup, log = "opencode", "opencode", None

    def __init__(self, sid, cwd, home):
        self.sid, self.cwd, self.started = sid, str(cwd), False

    def event(self, kind, **properties):
        return [("plugin", self.cwd, "event", {"type": kind, "properties": properties})]

    def message(self, sid, *parts):
        return [("plugin", self.cwd, "chat.message", sid, list(parts))]

    def prompt(self, t, text):
        new = [] if self.started else self.event("session.created", info={"id": self.sid})
        self.started = True
        return new + self.message(self.sid, {"type": "text", "text": text})

    def stop(self, t):
        return self.event("session.idle", sessionID=self.sid)

    def tool(self, t):
        return [("plugin", self.cwd, "tool.execute.after", self.sid)]

    def ask(self, t):
        return self.event("question.asked", sessionID=self.sid)

    def answer(self, t, text):
        return self.event("question.replied", sessionID=self.sid, answers=[[text]]) + self.tool(t)

    def interrupt(self, t):
        return self.stop(t)

    def subagent(self, t, text):
        child = f"{self.sid}-child-{int(t)}"
        self.child = child
        return (self.event("session.created", info={"id": child, "parentID": self.sid})
                + self.message(child, {"type": "text", "text": text}))

    def subagent_done(self, t):
        return self.event("session.idle", sessionID=self.child)

    def background_done(self, t):
        return self.message(self.sid, {"type": "text", "text": "task finished", "synthetic": True})


class Kilo(Opencode):
    name, setup = "kilo", "kilo"


class Codex:
    """Ember reads Codex's session file; there is no hook."""
    name, setup = "codex", None

    def __init__(self, sid, cwd, home):
        self.log = home / ".codex" / "sessions" / "2026" / "12" / "01" / f"rollout-2026-12-01T09-00-00-{sid}.jsonl"
        self.cwd, self.sid, self.started, self.asked = str(cwd), sid, False, 0

    def line(self, t, kind, **payload):
        return [("line", {"timestamp": iso(t), "type": kind, "payload": payload})]

    def prompt(self, t, text):
        new = [] if self.started else self.line(t, "session_meta", id=self.sid, cwd=self.cwd, source="cli",
                                                thread_source="user")
        self.started = True
        item = {"type": "UserMessage", "content": [{"type": "text", "text": text}]}
        return new + self.line(t, "event_msg", type="item_completed", item=item)

    def stop(self, t):
        return self.line(t, "event_msg", type="task_complete")

    def tool(self, t):
        return self.line(t, "response_item", type="function_call_output", call_id="c", output="ok")

    def ask(self, t):
        self.asked += 1
        return self.line(t, "response_item", type="function_call", name="request_user_input",
                         namespace="message_user", call_id=f"q{self.asked}", arguments="{}")

    def answer(self, t, text):
        return self.line(t, "response_item", type="function_call_output", call_id=f"q{self.asked}",
                         output=json.dumps({"answers": {"pick": {"answers": [text]}}}))

    def interrupt(self, t):
        return self.line(t, "event_msg", type="turn_aborted", reason="interrupted")


class Cline:
    """Ember reads Cline's session file, which Cline rewrites as a whole."""
    name, setup = "cline", None

    def __init__(self, sid, cwd, home):
        folder = home / ".cline" / "data" / "sessions" / sid
        self.log, self.cwd = folder / f"{sid}.messages.json", str(cwd)
        self.meta = (folder / f"{sid}.json", {"version": 1, "session_id": sid, "interactive": True, "cwd": self.cwd})

    def message(self, t, role, part):
        return [("line", {"role": role, "ts": int(t * 1000) + 500, "content": [part]})]

    def prompt(self, t, text):
        return self.message(t, "user", {"type": "text", "text": f"<user_input mode=\"act\">{text}</user_input>"})

    def stop(self, t):
        return self.message(t, "assistant", {"type": "text", "text": "done"})

    def tool(self, t):
        return self.message(t, "assistant", {"type": "tool_use", "id": "c", "name": "run_commands", "input": {}})

    def ask(self, t):
        return self.message(t, "assistant", {"type": "tool_use", "id": "q", "name": "ask_question", "input": {}})

    def answer(self, t, text):
        return self.message(t, "user", {"type": "tool_result", "tool_use_id": "q", "name": "ask_question",
                                        "content": text})

    def interrupt(self, t):
        return []


class Cursor:
    name, setup, log = "cursor", "cursor", None

    def __init__(self, sid, cwd, home):
        self.base = {"conversation_id": sid, "generation_id": "g", "cursor_version": "3.1.0",
                     "workspace_roots": [str(cwd)]}

    def hook(self, event, **fields):
        return [("hook", {**self.base, "hook_event_name": event, **fields})]

    def prompt(self, t, text):
        return self.hook("beforeSubmitPrompt", prompt=text, attachments=[])

    def stop(self, t):
        return self.hook("stop", status="completed", loop_count=0)

    def tool(self, t):
        return self.hook("afterFileEdit", file_path="a.js", edits=[{"old_string": "a", "new_string": "b"}])

    def interrupt(self, t):
        return self.hook("stop", status="aborted", loop_count=0)

    def terminal_closed(self, t):
        return self.hook("sessionEnd", reason="window_close")


class Antigravity:
    """It has no hook for a prompt, only one before each call to the model. The
    calls of a turn are numbered from 0."""
    name, setup, log = "antigravity", "antigravity", None

    def __init__(self, sid, cwd, home):
        self.sid, self.cwd = sid, str(cwd)

    def hook(self, event, sid=None, **fields):
        return [("hook", {"hookEventName": event, "conversationId": sid or self.sid, "rootConversationId": self.sid,
                          "workspacePaths": [self.cwd], **fields})]

    def prompt(self, t, text):
        self.said, self.calls = text, 0
        return self.hook("PreInvocation", invocationNum=0, initialNumSteps=0, lastUserInput=text)

    def stop(self, t, why="NO_TOOL_CALL"):
        return self.hook("Stop", executionNum=1, terminationReason=why, fullyIdle=True)

    def tool(self, t):
        self.calls += 1
        return (self.hook("PostToolUse", stepIdx=self.calls, toolCall={"name": "run_command", "args": {}})
                + self.hook("PreInvocation", invocationNum=self.calls, initialNumSteps=0, lastUserInput=self.said))

    def interrupt(self, t):
        return self.stop(t, "USER_CANCELED")

    def subagent(self, t, text):
        self.child = f"{self.sid}-child-{int(t)}"
        return self.hook("PreInvocation", self.child, invocationNum=0, initialNumSteps=0, lastUserInput=text)

    def subagent_done(self, t):
        return self.hook("Stop", self.child, executionNum=1, terminationReason="NO_TOOL_CALL", fullyIdle=True)


for tool in (Claude, Copilot, Gemini, Qwen):
    tool.killed = killed
ALL = {c.name: c for c in (Claude, Codex, Copilot, Gemini, Qwen, Opencode, Kilo, Cline, Cursor, Antigravity)}
