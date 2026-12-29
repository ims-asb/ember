"""The real watcher with real windows: does trying your own program count? Not kept in the repo."""
import ctypes, json, os, shutil, subprocess, sys, tempfile, time
exe = os.path.abspath(sys.argv[1])
win, mac = os.name == "nt", sys.platform == "darwin"
here = os.path.abspath(".github/tmp-own")
bad = []
def check(ok, what):
    print(("ok   " if ok else "BAD  ") + what, flush=True)
    if not ok: bad.append(what)

if mac:
    cg = ctypes.CDLL("/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices")
    class P(ctypes.Structure): _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]
    cg.CGEventCreateMouseEvent.restype = ctypes.c_void_p
    cg.CGEventCreateMouseEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint32, P, ctypes.c_uint32]
    cg.CGEventPost.argtypes = [ctypes.c_uint32, ctypes.c_void_p]
    def move(at=(300, 250)):
        for dx in (0, 6):
            cg.CGEventPost(0, cg.CGEventCreateMouseEvent(None, 5, P(at[0] + dx, at[1]), 0)); time.sleep(.05)
    def click(x, y):
        move((x, y))
        for kind in (1, 2):
            cg.CGEventPost(0, cg.CGEventCreateMouseEvent(None, kind, P(x, y), 0)); time.sleep(.1)
        time.sleep(1)
    def app(root, name, bundle):
        inside = f"{root}/{name}.app/Contents/MacOS"
        os.makedirs(inside, exist_ok=True)
        open(f"{root}/{name}.app/Contents/Info.plist", "w").write(
            '<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>'
            f'<key>CFBundleIdentifier</key><string>{bundle}</string><key>CFBundleName</key><string>{name}</string>'
            f'<key>CFBundleExecutable</key><string>{name}</string><key>CFBundlePackageType</key><string>APPL</string></dict></plist>')
        subprocess.run(["clang", "-fobjc-arc", "-framework", "Cocoa", "-o", f"{inside}/{name}", f"{here}/win.m"], check=True)
        return f"{root}/{name}.app"
    def launch(path, x=100):
        subprocess.run(["open", "-n", path, "--args", str(x), "100", "300" if x > 100 else "500", "400", "/tmp/at"], check=True); time.sleep(4)
    def front(path):
        subprocess.run(["open", path], check=True); time.sleep(1)
else:
    from ctypes import wintypes as W
    u = ctypes.windll.user32
    def move(at=(300, 250)):
        u.SetCursorPos(*at); u.mouse_event(1, 2, 0, 0, 0); u.mouse_event(1, -2, 0, 0, 0)
    def windows():
        got = []
        @ctypes.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
        def each(h, _):
            if u.IsWindowVisible(h): got.append(h)
            return True
        u.EnumWindows(each, 0)
        return got
    def start(args):
        before = set(windows())
        p = subprocess.Popen(args, creationflags=0x10); time.sleep(5)
        new = [h for h in windows() if h not in before]
        return new[0], p
    def front(h):
        u.ShowWindow(h, 9); u.keybd_event(0x12, 0, 0, 0); u.SetForegroundWindow(h); u.keybd_event(0x12, 0, 2, 0); time.sleep(1)

def use(secs, at=(300, 250)):
    end = time.time() + secs
    while time.time() < end: move(at); time.sleep(3)

def case(kind):
    root = os.path.realpath(tempfile.mkdtemp())
    proj, out, data = f"{root}/proj", f"{root}/outside", f"{root}/data"
    os.makedirs(f"{proj}/bin"); os.makedirs(out)
    subprocess.run(["git", "init", "-q", proj], check=True)
    env = {**os.environ, "EMBER_DIR": data}
    ember = lambda *a, inp=None: subprocess.run([exe, *a], env=env, cwd=proj, input=inp, text=True, capture_output=True, timeout=60)
    print(ember("auto", "on", "activity").stdout[:80])
    r = ember("hook", "claude-code", inp=json.dumps({"hook_event_name": "UserPromptSubmit", "session_id": "s", "cwd": proj, "prompt": "make the player jump"}))
    check(r.returncode == 0, f"{kind}: hook {r.stderr}")
    procs = []
    if mac:
        work = app(root, "Work", "org.alacritty"); launch(work)
    else:
        work, p = start(["conhost.exe", "cmd.exe"]); procs.append(p)
    front(work); use(25)
    at, spot = None, (300, 250)
    if kind in ("in the project", "a video beside it"):
        if mac:
            mine = app(f"{proj}/bin", "Mine", "com.example.mine"); launch(mine)
        else:
            shutil.copy(os.path.join(here, "mine.exe"), f"{proj}/bin/mygame.exe")
            mine, p = start([f"{proj}/bin/mygame.exe"]); procs.append(p)
    elif kind == "a bare program in the project":
        subprocess.run(["clang", "-fobjc-arc", "-framework", "Cocoa", "-o", f"{proj}/bin/bare", f"{here}/win.m"], check=True)
        procs.append(subprocess.Popen([f"{proj}/bin/bare", "700", "100", "300", "400", "/tmp/at"])); time.sleep(4)
        mine, spot = None, (850, 250); click(*spot)
    elif kind == "outside, started from the project":
        if mac:
            mine = app(out, "Other", "com.example.other"); os.chdir(proj); launch(mine); os.chdir(os.path.dirname(os.path.dirname(here)))
        else:
            shutil.copy(os.path.join(here, "mine.exe"), f"{out}/othergame.exe")
            p = os.getcwd(); os.chdir(proj); mine, q = start([f"{out}/othergame.exe"]); os.chdir(p); procs.append(q)
    else:  # a runtime running a script of the project (Mac)
        open(f"{proj}/game.py", "w").write("import pygame\npygame.init(); pygame.display.set_mode((400,300))\nwhile True:\n  [None for e in pygame.event.get()]; pygame.time.wait(50)\n")
        procs.append(subprocess.Popen([sys.executable, "game.py"], cwd=proj, env={**os.environ, "SDL_VIDEO_WINDOW_POS": "700,100"})); time.sleep(6)
        mine, spot = None, (850, 250); click(*spot)
    if kind == "a video beside it":
        # Another program, not yours, with the mouse left over it while yours is in front.
        if mac:
            video = app(out, "Other", "com.example.other"); launch(video, 700)
        else:
            shutil.copy(os.path.join(here, "mine.exe"), f"{out}/video.exe")
            video, v = start([f"{out}/video.exe"]); procs.append(v)
            u.SetWindowPos(mine, 0, 100, 100, 400, 300, 0); u.SetWindowPos(video, 0, 600, 100, 400, 300, 0)
        spot = (850, 250)
    if mine is not None: front(mine)
    if mac: print("     in front:", subprocess.run("lsappinfo info -only bundleid -only pid $(lsappinfo front)", shell=True, capture_output=True, text=True).stdout.replace("\n", " "))
    t_game = int(time.time())
    use(40, spot)
    t_end = int(time.time())
    time.sleep(45)
    try: log = [json.loads(l)["event"] for l in open(f"{data}/ledger.jsonl")]
    except OSError: log = []
    act = [(e["ts"] - t_game, e.get("secs")) for e in log if e["tool"] == "activity"]
    counted = sum(max(0, min(e["ts"], t_end) - max(e["ts"] - e["secs"], t_game)) for e in log if e["tool"] == "activity")
    total = sum(s for _, s in act)
    print(f"     activity stretches (end after the program came up, secs): {act}", flush=True)
    check(total > 0, f"{kind}: the watcher ran and counted the terminal")
    if kind.startswith("outside") or kind == "a video beside it": check(counted <= 5, f"{kind}: {counted} s of its 40 s counted")
    else: check(counted >= 25, f"{kind}: {counted} s of its 40 s counted")
    for p in procs: p.kill()
    if mac: subprocess.run("pkill -x Work; pkill -x Mine; pkill -x Other", shell=True)
    ember("auto", "off", "activity"); time.sleep(8)

if win:
    subprocess.run([r"C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe", "/nologo", "/target:winexe", "/out:" + os.path.join(here, "mine.exe"), os.path.join(here, "mine.cs")], check=True)
for kind in ["in the project", "outside, started from the project"] + ["a video beside it"] + (["a script in the project", "a bare program in the project"] if mac else []):
    print(f"\n== {kind}", flush=True)
    try: case(kind)
    except Exception as e:
        import traceback; traceback.print_exc(); check(False, f"{kind}: {e!r}")
print("\nBAD:", len(bad)); [print(" ", b) for b in bad]
sys.exit(1 if bad else 0)
