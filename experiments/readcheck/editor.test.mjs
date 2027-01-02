// SPDX-License-Identifier: AGPL-3.0-only
// Reads code in a real VS Code (code-server) with a real mouse wheel.
//   node experiments/readcheck/editor.test.mjs http://127.0.0.1:PORT/?folder=... SCREENSHOT.png
import { createRequire } from 'node:module';
const { chromium } = createRequire(import.meta.url)('playwright');
const [url, shot] = process.argv.slice(2);
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1200, height: 760 }, deviceScaleFactor: 2 });
await page.goto(url);
await page.waitForSelector('.monaco-workbench', { timeout: 30000 });
const bar = async () => (await page.locator('.statusbar-item', { hasText: 'AI lines looked at' }).innerText({ timeout: 20000 })).trim();
const wait = (ms) => page.waitForTimeout(ms);
await wait(4000);
await page.keyboard.press('Escape');
console.log('nothing open        ', await bar());
await page.locator('.explorer-folders-view .monaco-list-row', { hasText: 'boss.js' }).dblclick();
await wait(1500);
const box = await page.locator('.monaco-editor .view-lines').first().boundingBox();
await page.mouse.move(box.x + 200, box.y + 200);
for (let i = 0; i < 20; i++) { await page.mouse.wheel(0, 400); await wait(60); }
await wait(600);
console.log('flew to the end     ', await bar());
for (let i = 0; i < 20; i++) { await page.mouse.wheel(0, -400); await wait(20); }
for (let i = 0; i < 5; i++) { await wait(3000); await page.mouse.wheel(0, 20); }
console.log('read the first page ', await bar());
await page.mouse.wheel(0, 150);
await wait(900);
if (shot) await page.screenshot({ path: shot });
await browser.close();
