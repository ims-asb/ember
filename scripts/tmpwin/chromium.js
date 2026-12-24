const { chromium } = require('playwright');
const fs = require('fs'), os = require('os'), path = require('path'), http = require('http');
const EXT = path.resolve(__dirname, '../../extension');
const EMBER = path.join(os.homedir(), '.ember');
const ledger = () => fs.readFileSync(path.join(EMBER, 'ledger.jsonl'), 'utf8').trim().split('\n');
const reset = () => fs.rmSync(path.join(EMBER, 'browser_last'), { force: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function open(channel) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'p-'));
  const ctx = await chromium.launchPersistentContext(dir, {
    channel, headless: false,
    ignoreDefaultArgs: ['--disable-extensions'],
    args: ['--enable-unsafe-extension-debugging'].concat(
      channel === 'chrome' ? [] : [`--load-extension=${EXT}`, `--disable-extensions-except=${EXT}`]),
  });
  if (channel === 'chrome') {
    const cdp = await ctx.browser().newBrowserCDPSession();
    await cdp.send('Extensions.loadUnpacked', { path: EXT });
  }
  const sw = ctx.serviceWorkers().find((w) => w.url().includes('blnepbap')) ||
    await ctx.waitForEvent('serviceworker', { timeout: 30000 });
  return { ctx, sw };
}

(async () => {
  const server = http.createServer((q, r) => r.end('<h1>dev page</h1>')).listen(3999);
  let failed = 0;
  for (const channel of ['msedge', 'chrome']) {
    try {
      reset();
      const { ctx, sw } = await open(channel);
      console.log(channel, ctx.browser()?.version(), sw.url());
      const send = (m) => sw.evaluate((m) => chrome.runtime.sendNativeMessage('dev.ember.host', m), m);
      console.log(channel, 'projects', JSON.stringify(await send({ type: 'projects' })));
      const before = ledger().length;
      const r = await send({ type: 'ping' });
      console.log(channel, 'ping', JSON.stringify(r), ledger().at(-1));
      if (!r.ok || !r.logged || ledger().length !== before + 1) throw new Error('ping not logged');
      // The whole loop: tick the box, look at a localhost page, wait for the alarm.
      reset();
      await sw.evaluate(() => chrome.storage.local.set({ enabled: true }));
      const page = await ctx.newPage();
      await page.goto('http://localhost:3999/');
      await page.bringToFront();
      let s = {};
      for (let i = 0; i < 20 && !s.lastOk && !s.lastError; i++) {
        await page.mouse.move(10 + i, 10);
        await sleep(5000);
        s = await sw.evaluate(() => chrome.storage.local.get(['lastOk', 'lastError']));
      }
      const state = await sw.evaluate(() => new Promise((r) => chrome.idle.queryState(60, r)));
      const why = await sw.evaluate(async () => {
        const w = await chrome.windows.getLastFocused().catch((e) => ({ error: e.message }));
        const tabs = await chrome.tabs.query({});
        return { focused: w.focused, win: w.id, error: w.error,
          tabs: tabs.map((t) => [t.windowId, t.active, t.url || '(hidden)']),
          alarms: (await chrome.alarms.getAll()).map((a) => a.name) };
      });
      console.log(channel, 'diag', JSON.stringify(why));
      console.log(channel, 'alarm tick', JSON.stringify(s), 'idle state', state, ledger().at(-1).slice(-90));
      if (!s.lastOk) throw new Error('the alarm never sent a tick');
      await ctx.close();
    } catch (e) {
      console.log(channel, 'FAILED', e.message);
      failed++;
    }
  }
  server.close();
  process.exit(failed ? 1 : 0);
})();
