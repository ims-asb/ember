"""End to end on a real desktop: hook -> watcher -> log. Not kept in the repo."""
import json, os, subprocess, sys, tempfile, time
exe, front, other = os.path.abspath(sys.argv[1]), sys.argv[2], sys.argv[3]
win, mac = os.name == "nt", sys.platform == "darwin"
d = tempfile.mkdtemp(); env = {**os.environ, "EMBER_DIR": d}
work = os.path.join(d, "game"); os.mkdir(work)
if win:
    import ctypes; u = ctypes.windll.user32
if mac:
    import ctypes
    cg = ctypes.CDLL("/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices")
    class P(ctypes.Structure): _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]
    cg.CGEventCreateMouseEvent.restype = ctypes.c_void_p
    cg.CGEventCreateMouseEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint32, P, ctypes.c_uint32]
    cg.CGEventPost.argtypes = [ctypes.c_uint32, ctypes.c_void_p]
    cg.CGEventSourceSecondsSinceLastEventType.restype = ctypes.c_double
    cg.CGEventSourceSecondsSinceLastEventType.argtypes = [ctypes.c_int32, ctypes.c_uint32]
def nudge():
    if win: u.mouse_event(1, 1, 0, 0, 0); u.mouse_event(1, -1, 0, 0, 0)
    elif mac:
        for x in (300, 310): cg.CGEventPost(0, cg.CGEventCreateMouseEvent(None, 5, P(x, 300), 0)); time.sleep(.05)
    else: subprocess.run(["xdotool", "mousemove_relative", "3", "0"])
def bring(app):
    if win: subprocess.Popen(app, creationflags=0x10)
    elif mac: subprocess.run(["open", "-a", app])
    else: subprocess.Popen(app.split())
    time.sleep(4)
def ember(*a, inp=None): return subprocess.run([exe, *a], env=env, cwd=work, input=inp, text=True, capture_output=True, timeout=60)
print(ember("status").stdout)
hook = json.dumps({"hook_event_name": "UserPromptSubmit", "session_id": "s", "cwd": work, "prompt": "add a jump button to the menu", "prompt_id": "x"})
ember("hook", "claude-code", inp=hook); time.sleep(3)
assert not os.path.exists(d + "/activity-watch.lock"), "started before the notice"
print("not told: nothing started")
print(ember("auto", "on", "activity").stdout)
bring(front); r = ember("hook", "claude-code", inp=hook); print(r.stderr); time.sleep(2)
assert os.path.exists(d + "/activity-watch.lock"), "watcher did not start"
def go(secs):
    end = time.time() + secs
    while time.time() < end: nudge(); time.sleep(4)
nudge(); time.sleep(1)
if mac: print("idle hid/combined", cg.CGEventSourceSecondsSinceLastEventType(1, 0xFFFFFFFF), cg.CGEventSourceSecondsSinceLastEventType(0, 0xFFFFFFFF), subprocess.run("lsappinfo info -only bundleid $(lsappinfo front)", shell=True, capture_output=True, text=True).stdout)
t0 = time.time(); go(22); a = time.time()
time.sleep(36)      # hands off
bring(other); go(10)
def active(): return [e["event"] for e in map(json.loads, open(d + "/ledger.jsonl")) if e["event"]["kind"] == "active"]
got = active(); print(got, "start", int(t0), "hands off", int(a))
total = sum(e["secs"] for e in got)
assert 14 <= total <= 30, total
assert max(e["ts"] for e in got) <= a + 2, "counted after hands off, or in another app"
print(ember("explain", "--all").stdout, ember("verify").stdout)
print(ember("auto", "off", "activity").stdout); time.sleep(8)
assert not os.path.exists(d + "/activity-watch.lock"), "still running"
print("PASS")
