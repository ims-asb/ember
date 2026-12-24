# WebDriver may not open an extension's pages, so this runs a copy of the
# extension whose background script also does the checks by itself.
import http.server, os, pathlib, shutil, tempfile, threading, time
from selenium import webdriver
from selenium.webdriver.firefox.service import Service

ext = pathlib.Path(__file__).resolve().parents[2] / "extension"
copy = pathlib.Path(tempfile.mkdtemp()) / "extension"
shutil.copytree(ext, copy)
with open(copy / "background.js", "a", encoding="utf-8") as f:
    f.write("""
(async () => {
  const report = (what) => fetch("http://localhost:3998/?" + encodeURIComponent(what));
  try {
    await report("projects " + JSON.stringify(await api.runtime.sendNativeMessage(HOST, { type: "projects" })));
    await report("ping " + JSON.stringify(await api.runtime.sendNativeMessage(HOST, { type: "ping" })));
    await api.storage.local.set({ enabled: true });
    api.storage.onChanged.addListener((c) => {
      if (c.lastOk) report("alarm tick ok");
      if (c.lastError && c.lastError.newValue) report("alarm error " + c.lastError.newValue);
    });
  } catch (e) { await report("error " + e.message); }
})();
""")
xpi = shutil.make_archive(os.path.join(tempfile.mkdtemp(), "ember"), "zip", copy)
ledger = pathlib.Path.home() / ".ember" / "ledger.jsonl"
(ledger.parent / "browser_last").unlink(missing_ok=True)
seen = []


class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        from urllib.parse import unquote
        if "?" in self.path:
            seen.append(unquote(self.path.split("?", 1)[1]))
            print(seen[-1], flush=True)
        self.send_response(200)
        self.send_header("Access-Control-Allow-Origin", "*")
        self.end_headers()
        self.wfile.write(b"<h1>dev page</h1>")

    def log_message(self, *a):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 3998), H)
threading.Thread(target=server.serve_forever, daemon=True).start()
before = len(ledger.read_text(encoding="utf-8").splitlines())
gecko = os.environ.get("GeckoWebDriver")
svc = Service(os.path.join(gecko, "geckodriver.exe")) if gecko else Service()
d = webdriver.Firefox(service=svc)
try:
    print("firefox", d.capabilities["browserVersion"])
    d.install_addon(xpi, temporary=True)
    d.get("http://localhost:3998/")
    for _ in range(100):
        if any(s.startswith(("alarm", "error")) for s in seen):
            break
        time.sleep(1)
finally:
    d.quit()
    server.shutdown()
lines = ledger.read_text(encoding="utf-8").splitlines()
print("logged", len(lines) - before, lines[-1][-90:])
assert any('"logged":true' in s for s in seen), "ping not logged"
assert "alarm tick ok" in seen, "the alarm never sent a tick"
