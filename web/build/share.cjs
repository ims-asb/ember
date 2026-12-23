// Draws the link-preview pictures in web/assets/share/ (1200 x 630 PNG).
// Only needed when a title changes. Needs Node with playwright-core and a
// Chromium (set CHROMIUM to its path, or install @sparticuz/chromium):
//   NODE_PATH=path/to/node_modules node web/build/share.cjs
const path = require('path');
const fs = require('fs');
const { chromium: pw } = require('playwright-core');

const WEB = path.resolve(__dirname, '..');
const OUT = path.join(WEB, 'assets', 'share');
const FONT = 'file://' + path.join(WEB, 'assets', 'fonts', 'figtree-latin.woff2');

// [file, background, title, line under it]
const CARDS = [
  ['home', '#ff8c37', 'Show you<br>did it.', 'Ember logs the hours you build with AI tools and git.'],
  ['help', '#17171d', 'Ember help', 'Install, connect your AI tools, read your time, send receipts.'],
  ['download', '#338eda', 'Download Ember', 'Mac, Windows and Linux.'],
  ['whats-new', '#f1c40f', 'What\u2019s new', 'What changed in Ember, in plain words.'],
  ['wrapped', '#ec3750', 'Ember Wrapped', 'Your year of building, from your own Ember log.'],
  ['review-demo', '#fff6eb', 'Reviewer demo', 'How a program reviewer reads Ember receipts.'],
];

const MARK = '<svg viewBox="0 0 100 100" width="84" height="84"><g fill="currentColor"><rect x="10" y="12" width="20" height="76" rx="5"/><rect x="10" y="12" width="56" height="20" rx="5"/><rect x="72" y="12" width="18" height="20" rx="5"/><rect x="10" y="40" width="62" height="20" rx="5"/><rect x="10" y="68" width="80" height="20" rx="5"/></g></svg>';

function page(bg, title, line) {
  const ink = bg === '#17171d' ? '#fff6eb' : '#17171d';
  const bars = ['#ff8c37', '#ec3750', '#f1c40f', '#338eda'].filter((c) => c !== bg);
  return `<!doctype html><html><head><style>
@font-face{font-family:F;font-weight:300 900;src:url(${FONT}) format("woff2")}
html,body{margin:0;width:1200px;height:630px;overflow:hidden}
body{background:${bg};color:${ink};font-family:F,sans-serif;display:flex;flex-direction:column;justify-content:space-between;padding:64px 72px 0;box-sizing:border-box}
.top{display:flex;align-items:center;gap:20px;font-weight:800;font-size:64px;letter-spacing:-.04em}
h1{margin:0;font-weight:800;font-size:${title.includes('<br>') ? 150 : 132}px;line-height:.86;letter-spacing:-.06em}
p{margin:22px 0 0;font-size:34px;font-weight:600;max-width:900px}
.bars{display:flex;gap:10px;margin:40px -72px 0;height:44px}
.bars i{flex:1;display:block}
</style></head><body>
<div class="top">${MARK}ember</div>
<div><h1>${title}</h1><p>${line}</p></div>
<div class="bars">${bars.map((c) => `<i style="background:${c}"></i>`).join('')}</div>
</body></html>`;
}

(async () => {
  let executablePath = process.env.CHROMIUM;
  let args = [];
  if (!executablePath) {
    const sc = require('@sparticuz/chromium').default || require('@sparticuz/chromium');
    executablePath = await sc.executablePath();
    args = sc.args;
  }
  const browser = await pw.launch({ executablePath, args, headless: true });
  const p = await browser.newPage({ viewport: { width: 1200, height: 630 } });
  fs.mkdirSync(OUT, { recursive: true });
  for (const [file, bg, title, line] of CARDS) {
    await p.setContent(page(bg, title, line), { waitUntil: 'load' });
    await p.evaluate(() => document.fonts.ready);
    await p.screenshot({ path: path.join(OUT, `${file}.png`) });
    console.log(`${file}.png`);
  }
  await browser.close();
})();
