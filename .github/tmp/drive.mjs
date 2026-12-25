import { chromium } from "playwright-core";
import { execFileSync } from "node:child_process";
const browser = await chromium.connectOverCDP("http://127.0.0.1:9222");
const page = browser.contexts()[0].pages()[0];
page.on("console", (m) => console.log("console:", m.type(), m.text()));
page.on("pageerror", (e) => console.log("pageerror:", e.message));
let n = 0;
const shot = async (name) => {
  await page.waitForTimeout(4000);
  await page.screenshot({ path: `shots/${++n}-${name}.png`, fullPage: true });
  console.log(`=== ${name}\n` + (await page.locator("body").innerText()));
};
const click = async (sel) => {
  if (await page.locator(sel).isVisible()) await page.click(sel);
  else console.log("not visible:", sel);
};
console.log("window", await page.evaluate(() => [innerWidth, innerHeight]));
await shot("first-open");
await click("#setup-all");
await shot("after-set-up-all");
await click("#back");
await shot("main-empty");
const hook = (o) => execFileSync("ember", ["hook", "claude-code"], {
  input: JSON.stringify({ session_id: "s1", cwd: process.env.TEMP + "\\proj", ...o }), shell: true,
});
hook({ hook_event_name: "UserPromptSubmit", prompt: "hi" });
await page.waitForTimeout(45000);
hook({ hook_event_name: "Stop" });
hook({ hook_event_name: "UserPromptSubmit", prompt: "more" });
await shot("after-two-prompts");
await click("#pause");
await shot("paused");
await click("#pause");
await click("#open-lapse");
await shot("timelapse");
await click("#lapse-back");
await click("#open-setup");
await shot("setup");
console.log(execFileSync("ember", ["doctor"], { shell: true }).toString());
await browser.close();
