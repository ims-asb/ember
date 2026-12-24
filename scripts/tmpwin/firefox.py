import json, os, pathlib, shutil, tempfile
from selenium import webdriver
from selenium.webdriver.firefox.service import Service

ext = pathlib.Path(__file__).resolve().parents[2] / "extension"
xpi = shutil.make_archive(os.path.join(tempfile.mkdtemp(), "ember"), "zip", ext)
ledger = pathlib.Path.home() / ".ember" / "ledger.jsonl"
(ledger.parent / "browser_last").unlink(missing_ok=True)

uuid = "11111111-2222-3333-4444-555555555555"
opts = webdriver.FirefoxOptions()
opts.add_argument("-headless")
opts.set_preference("extensions.webextensions.uuids", json.dumps({"ember@ember.dev": uuid}))
gecko = os.environ.get("GeckoWebDriver")
svc = Service(os.path.join(gecko, "geckodriver.exe")) if gecko else Service()
d = webdriver.Firefox(options=opts, service=svc)
try:
    d.install_addon(xpi, temporary=True)
    d.get(f"moz-extension://{uuid}/popup.html")
    d.set_script_timeout(60)
    send = """
      const [msg, done] = arguments;
      const w = window.wrappedJSObject || window;
      const api = typeof browser !== "undefined" ? browser : w.browser;
      api.runtime.sendNativeMessage("dev.ember.host", typeof cloneInto === "function" ? cloneInto(msg, w) : msg)
        .then((r) => done(JSON.stringify(r)), (e) => done("error: " + e.message));
    """
    print("firefox", d.capabilities["browserVersion"])
    print("projects", d.execute_async_script(send, {"type": "projects"}))
    before = len(ledger.read_text(encoding="utf-8").splitlines())
    r = d.execute_async_script(send, {"type": "ping"})
    lines = ledger.read_text(encoding="utf-8").splitlines()
    print("ping", r, lines[-1])
    assert len(lines) == before + 1 and '"logged":true' in r, "ping not logged"
finally:
    d.quit()
