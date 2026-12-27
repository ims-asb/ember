"""Two screens on a real desktop: what Ember is told, and what the real watcher logs. Not kept in the repo."""
import ctypes, json, os, subprocess, sys, tempfile, time, glob
exe, unit = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
win, mac = os.name == "nt", sys.platform == "darwin"
bad = []

def check(ok, what):
    print(("ok   " if ok else "BAD  ") + what, flush=True)
    if not ok: bad.append(what)

def looks():
    out = subprocess.run([unit, "--exact", "desk::tests::the_real_answers_make_sense", "--nocapture"],
                         capture_output=True, text=True, timeout=60)
    line = [l for l in out.stdout.splitlines() if "mouse over" in l]
    return line[0][line[0].index("idle"):] if line else out.stdout + out.stderr

if mac:
    WORK, OTHER = "org.alacritty", "com.example.other"
    cg = ctypes.CDLL("/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices")
    class P(ctypes.Structure): _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]
    cg.CGEventCreateMouseEvent.restype = ctypes.c_void_p
    cg.CGEventCreateMouseEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint32, P, ctypes.c_uint32]
    cg.CGEventPost.argtypes = [ctypes.c_uint32, ctypes.c_void_p]
    def move(x, y):
        for dx in (0, 4):
            cg.CGEventPost(0, cg.CGEventCreateMouseEvent(None, 5, P(x + dx, y), 0)); time.sleep(.05)
    # Our own two apps, so that no permission to script other apps is needed. One
    # says it is Alacritty (a terminal Ember knows), the other is nothing it knows.
    NAMES = {WORK: "Work", OTHER: "Other"}
    def build():
        for app, name in NAMES.items():
            os.makedirs(f"/tmp/{name}.app/Contents/MacOS", exist_ok=True)
            open(f"/tmp/{name}.app/Contents/Info.plist", "w").write(
                '<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>'
                f'<key>CFBundleIdentifier</key><string>{app}</string><key>CFBundleName</key><string>{name}</string>'
                f'<key>CFBundleExecutable</key><string>{name}</string><key>CFBundlePackageType</key><string>APPL</string></dict></plist>')
            subprocess.run(["clang", "-fobjc-arc", "-framework", "Cocoa", "-o", f"/tmp/{name}.app/Contents/MacOS/{name}", ".github/tmp-screens/win.m"], check=True)
    def place(app, x, y, w, h):
        name = NAMES[app]
        subprocess.run(["pkill", "-x", name]); time.sleep(1)
        at = f"/tmp/{name}.at"
        if os.path.exists(at): os.remove(at)
        subprocess.run(["open", "-n", f"/tmp/{name}.app", "--args", str(x), str(y), str(w), str(h), at], check=True)
        for _ in range(30):
            time.sleep(1)
            if os.path.exists(at): break
        print("    ", name, "is at", open(at).read() if os.path.exists(at) else "?")
    def front(app):
        subprocess.run(["open", f"/tmp/{NAMES[app]}.app"], check=True); time.sleep(2)
    def open_both():
        build()
else:
    from ctypes import wintypes as W
    WORK, OTHER = "cmd.exe", "notepad.exe"
    u, k = ctypes.windll.user32, ctypes.windll.kernel32
    ctypes.windll.shcore.SetProcessDpiAwareness(2)  # this script places windows in real pixels
    def move(x, y):
        u.SetCursorPos(x, y); u.mouse_event(1, 2, 0, 0, 0); u.mouse_event(1, -2, 0, 0, 0); time.sleep(.1)
    HWND = {}
    def windows():
        got = []
        @ctypes.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
        def each(h, _):
            if u.IsWindowVisible(h):
                buf = ctypes.create_unicode_buffer(200); u.GetClassNameW(h, buf, 200); got.append((h, buf.value))
            return True
        u.EnumWindows(each, 0)
        return got
    def open_both():
        for app, args, classes in ((WORK, ["conhost.exe", "cmd.exe"], {"ConsoleWindowClass"}), (OTHER, ["notepad.exe"], {"Notepad"})):
            before = {h for h, _ in windows()}
            subprocess.Popen(args, creationflags=0x10); time.sleep(5)
            new = [(h, c) for h, c in windows() if h not in before]
            print("    new windows:", [c for _, c in new])
            HWND[app] = next((h for h, c in new if c in classes), new[0][0] if new else None)
    def place(app, x, y, w, h):
        u.ShowWindow(HWND[app], 9); u.SetWindowPos(HWND[app], 0, x, y, w, h, 0x0040); time.sleep(.5)
        u.SetWindowPos(HWND[app], 0, x, y, w, h, 0x0040); time.sleep(1)
        r = W.RECT(); u.GetWindowRect(HWND[app], ctypes.byref(r)); print("    ", app, "is at", r.left, r.top, r.right, r.bottom)
    def front(app):
        u.keybd_event(0x12, 0, 0, 0); u.SetForegroundWindow(HWND[app]); u.keybd_event(0x12, 0, 2, 0); time.sleep(1.5)

def screens():
    if mac:
        n = ctypes.c_uint32(); ids = (ctypes.c_uint32 * 8)()
        cg.CGGetActiveDisplayList(8, ids, ctypes.byref(n))
        class R(ctypes.Structure): _fields_ = [("o", P), ("s", P)]
        cg.CGDisplayBounds.restype = R; cg.CGDisplayBounds.argtypes = [ctypes.c_uint32]
        out = [cg.CGDisplayBounds(ids[i]) for i in range(n.value)]
        return [(int(b.o.x), int(b.o.y), int(b.s.x), int(b.s.y)) for b in out]
    got = []
    @ctypes.WINFUNCTYPE(W.BOOL, W.HANDLE, W.HDC, ctypes.POINTER(W.RECT), W.LPARAM)
    def each(m, dc, r, _):
        r = r.contents; got.append((r.left, r.top, r.right - r.left, r.bottom - r.top)); return True
    u.EnumDisplayMonitors(None, None, each, 0)
    return sorted(got, key=lambda s: (s[0], s[1]) != (0, 0))

def arrangement(tag):
    two = screens()
    print(f"\n== {tag}: screens {two}", flush=True)
    check(len(two) == 2, f"{tag}: two screens")
    if len(two) != 2: return
    main, second = two
    spot = lambda s, f: (s[0] + int(s[2] * f), s[1] + int(s[3] * f))
    box = lambda s: (s[0] + 80, s[1] + 80, 640, 420)
    centre = lambda s: (s[0] + 80 + 320, s[1] + 80 + 250)
    for work_on, other_on, how in ((main, second, "terminal on the first screen"), (second, main, "terminal on the second screen")):
        place(WORK, *box(work_on)); place(OTHER, *box(other_on))
        for app in (WORK, OTHER):
            front(app)
            for where, name in ((centre(work_on), WORK), (centre(other_on), OTHER)):
                move(*where); time.sleep(.5)
                got = looks()
                want = f'front Some("{app}"), mouse over Some("{name}")'
                check(want in got, f"{tag}, {how}, {app.split('.')[-1]} in front, mouse over {name.split('.')[-1]}: {got}")
                check("idle Some(0)" in got or "idle Some(1)" in got or "idle Some(2)" in got, f"{tag}: a move on that screen resets idle")
    return main, second

def watcher(main, second):
    """The real watcher: your terminal in front, an agent working, the mouse on the other screen."""
    d = tempfile.mkdtemp(); env = {**os.environ, "EMBER_DIR": d}
    work = os.path.join(d, "game"); os.mkdir(work)
    ember = lambda *a, inp=None: subprocess.run([exe, *a], env=env, cwd=work, input=inp, text=True, capture_output=True, timeout=60)
    hook = lambda name, **k: ember("hook", "claude-code", inp=json.dumps({"hook_event_name": name, "session_id": "s", "cwd": work, "prompt_id": "x", **k}))
    def active():
        try: lines = open(d + "/ledger.jsonl").read().splitlines()
        except OSError: return 0
        return sum(e["event"].get("secs", 0) for e in map(json.loads, lines) if e["event"]["kind"] == "active")
    def use(where, secs, every=4):
        end = time.time() + secs
        while time.time() < end: move(*where); time.sleep(every)
    place(WORK, main[0] + 80, main[1] + 80, 640, 420); place(OTHER, second[0] + 80, second[1] + 80, 640, 420)
    over_work, over_other = (main[0] + 400, main[1] + 330), (second[0] + 400, second[1] + 330)
    print(ember("auto", "on", "activity").stdout[:200])
    front(WORK)
    hook("UserPromptSubmit", prompt="add a jump button to the menu")
    time.sleep(8); front(WORK)
    check(os.path.exists(d + "/activity-watch.lock"), "the watcher runs")
    t = active(); use(over_other, 45); time.sleep(36); scrolled = active() - t
    check(scrolled <= 6, f"agent working, scrolling on the other screen: {scrolled} s")
    front(WORK); t = active(); use(over_work, 40); time.sleep(36); typed = active() - t
    check(typed >= 25, f"agent working, using the terminal: {typed} s")
    hook("Stop"); front(WORK); t = active(); use(over_other, 40); time.sleep(36); after = active() - t
    check(after >= 25, f"agent done, mouse left on the other screen, used every 4 s: {after} s")
    t = active(); use(over_other, 60, every=17); time.sleep(36); slow = active() - t
    check(slow <= 6, f"agent done, scrolling the other screen every 17 s: {slow} s")
    print(ember("verify").stdout)
    ember("auto", "off", "activity")

if mac:
    subprocess.run(["clang", "-fobjc-arc", "-framework", "Cocoa", "-framework", "CoreGraphics", "-o", "/tmp/vdisp", ".github/tmp-screens/vdisp.m"], check=True)
    open_both()
    for side in ("right", "left", "above"):
        v = subprocess.Popen(["/tmp/vdisp", side], stdout=subprocess.PIPE, text=True)
        print(v.stdout.readline().strip())
        got = arrangement(side)
        if got and side == "left": watcher(*got)
        v.kill(); v.wait(); time.sleep(3)
else:
    open_both()
    class DEVMODE(ctypes.Structure):
        _fields_ = [("name", W.WCHAR * 32), ("spec", W.WORD), ("drv", W.WORD), ("size", W.WORD), ("extra", W.WORD),
                    ("fields", W.DWORD), ("x", W.LONG), ("y", W.LONG), ("orient", W.DWORD), ("fixed", W.DWORD),
                    ("color", ctypes.c_short), ("duplex", ctypes.c_short), ("yres", ctypes.c_short), ("tt", ctypes.c_short),
                    ("collate", ctypes.c_short), ("form", W.WCHAR * 32), ("logpix", W.WORD), ("bpp", W.DWORD),
                    ("w", W.DWORD), ("h", W.DWORD), ("flags", W.DWORD), ("freq", W.DWORD), ("rest", W.DWORD * 8)]
    class DISPLAY(ctypes.Structure):
        _fields_ = [("cb", W.DWORD), ("name", W.WCHAR * 32), ("string", W.WCHAR * 128), ("flags", W.DWORD),
                    ("id", W.WCHAR * 128), ("key", W.WCHAR * 128)]
    def devices():
        out, i = [], 0
        while True:
            d = DISPLAY(); d.cb = ctypes.sizeof(d)
            if not u.EnumDisplayDevicesW(None, i, ctypes.byref(d), 0): return out
            if d.flags & 1: out.append((d.name, d.flags))
            i += 1
    def put(x, y, size=None):
        name = next(n for n, f in devices() if not f & 4)
        m = DEVMODE(); m.size = ctypes.sizeof(m)
        u.EnumDisplaySettingsW(name, -1, ctypes.byref(m))
        m.fields, m.x, m.y = 0x20, x, y
        if size: m.fields, m.w, m.h = 0x20 | 0x80000 | 0x100000, *size
        print("    move second screen:", u.ChangeDisplaySettingsExW(name, ctypes.byref(m), None, 1 | 0x10000000, None), u.ChangeDisplaySettingsExW(None, None, None, 0, None))
        time.sleep(3)
    def scale(steps):
        """Set the second screen's scaling `steps` above 100% (2 is 150%)."""
        n, m = ctypes.c_uint32(), ctypes.c_uint32()
        u.GetDisplayConfigBufferSizes(2, ctypes.byref(n), ctypes.byref(m))
        paths, modes = (ctypes.c_byte * (72 * n.value))(), (ctypes.c_byte * (64 * m.value))()
        u.QueryDisplayConfig(2, ctypes.byref(n), paths, ctypes.byref(m), modes, None)
        class HEAD(ctypes.Structure): _fields_ = [("type", ctypes.c_int), ("size", ctypes.c_uint), ("lo", ctypes.c_uint), ("hi", ctypes.c_int), ("id", ctypes.c_uint)]
        class GET(ctypes.Structure): _fields_ = [("h", HEAD), ("min", ctypes.c_int), ("cur", ctypes.c_int), ("max", ctypes.c_int)]
        class SET(ctypes.Structure): _fields_ = [("h", HEAD), ("rel", ctypes.c_int)]
        for i in range(n.value):
            raw = bytes(paths)[72 * i:72 * i + 72]
            lo, hi, sid = int.from_bytes(raw[0:4], "little"), int.from_bytes(raw[4:8], "little", signed=True), int.from_bytes(raw[8:12], "little")
            g = GET(HEAD(-3, ctypes.sizeof(GET), lo, hi, sid))
            r = u.DisplayConfigGetDeviceInfo(ctypes.byref(g))
            print("    screen", i, "scaling read", r, g.min, g.cur, g.max)
            if i == n.value - 1 and r == 0:
                s = SET(HEAD(-4, ctypes.sizeof(SET), lo, hi, sid), min(g.min + steps, g.max))
                print("    scaling set", u.DisplayConfigSetDeviceInfo(ctypes.byref(s)))
        time.sleep(3)
        @ctypes.WINFUNCTYPE(W.BOOL, W.HANDLE, W.HDC, ctypes.POINTER(W.RECT), W.LPARAM)
        def dpi(mon, dc, r, _):
            x, y = ctypes.c_uint(), ctypes.c_uint(); ctypes.windll.shcore.GetDpiForMonitor(W.HANDLE(mon), 0, ctypes.byref(x), ctypes.byref(y))
            print("    screen at", r.contents.left, r.contents.top, "scaled", round(x.value / 96 * 100), "%"); return True
        u.EnumDisplayMonitors(None, None, dpi, 0)
    print("devices", devices())
    w2, h2 = screens()[1][2:]
    for side, at in (("right", None), ("left", (-w2, 0)), ("above", (0, -h2))):
        if at: put(*at)
        if at: check(screens()[1][:2] == at, f"the second screen is {side}")
        got = arrangement(side)
        if got and side == "left": watcher(*got)
    two = screens()
    if len(two) == 2:
        put(two[0][2], 0, (1920, 1080)); scale(2); arrangement("right, second screen 1920x1080 and scaled")
        put(-1920, 0); check(screens()[1][0] < 0, "the scaled screen is left"); arrangement("left, second screen 1920x1080 and scaled")
print("\nBAD:", len(bad)); [print(" ", b) for b in bad]
sys.exit(1 if bad else 0)
