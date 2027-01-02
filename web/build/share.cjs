// Draws the link-preview pictures in web/assets/share/ (1200 x 630 PNG).
// Only needed when a title changes. Needs Node with playwright-core and a
// Chromium (set CHROMIUM to its path, or install @sparticuz/chromium):
//   NODE_PATH=path/to/node_modules node web/build/share.cjs
const path = require('path');
const fs = require('fs');
const { chromium: pw } = require('playwright-core');

const WEB = path.resolve(__dirname, '..');
const OUT = path.join(WEB, 'assets', 'share');
// Inlined, because a page made with setContent can't load file:// addresses.
const FONT = 'data:font/woff2;base64,' + fs.readFileSync(path.join(WEB, 'assets', 'fonts', 'bricolage-latin-wght-normal.woff2'), 'base64');

// [file, title, line under it]
const CARDS = [
  ['home', 'Show you did it.', 'A time tracker for building with AI.'],
  ['help', 'Ember help', 'Install it, connect your AI tools, read your time, send a receipt.'],
  ['download', 'Download Ember', 'For Mac, Windows and Linux.'],
  ['whats-new', 'What\u2019s new in Ember', 'What changed in each release.'],
  ['wrapped', 'Ember Wrapped', 'Your year of building, from your own Ember log.'],
  ['review-demo', 'Reviewing Ember receipts', 'A made-up week to practice on.'],
];

const MARK = '<svg viewBox="0 0 100 100" width="120" height="120"><g fill="#f9761f"><rect x="10" y="12" width="20" height="76" rx="5"/><rect x="10" y="12" width="56" height="20" rx="5"/><rect x="72" y="12" width="18" height="20" rx="5"/><rect x="10" y="68" width="80" height="20" rx="5"/></g><rect x="10" y="40" width="62" height="20" rx="5" fill="#b23c08"/></svg>';

// A bar of time burning off into square sparks, as on the site.
const BURN = '<svg viewBox="0 0 408 40" width="408" height="40" fill="#f9761f"><rect width="280" height="40"/><rect x="280" y="20" width="20" height="20"/><rect x="300" width="20" height="20" opacity=".65"/><rect x="340" y="20" width="20" height="20" opacity=".65"/><rect x="380" width="20" height="20" opacity=".35"/></svg>';

function page(title, line) {
  return `<!doctype html><html><head><style>
@font-face{font-family:F;font-weight:200 800;src:url(${FONT}) format("woff2")}
html,body{margin:0;width:1200px;height:630px;overflow:hidden}
body{background:#fdf6ee;color:#3a1606;font-family:F,sans-serif;display:flex;flex-direction:column;justify-content:space-between;align-items:flex-start;padding:72px 80px;box-sizing:border-box}
svg{margin-left:-12px}
h1{margin:0;font-weight:800;font-size:84px;line-height:1.05;letter-spacing:-.03em}
p{margin:18px 0 0;font-size:36px;color:#80503a}
.burn{display:block;margin-top:34px}
</style></head><body>${MARK}<div><h1>${title}</h1><p>${line}</p><div class="burn">${BURN}</div></div></body></html>`;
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
  for (const [file, title, line] of CARDS) {
    await p.setContent(page(title, line), { waitUntil: 'load' });
    await p.evaluate(() => document.fonts.ready);
    await p.screenshot({ path: path.join(OUT, `${file}.png`) });
    console.log(`${file}.png`);
  }
  await browser.close();
})();
