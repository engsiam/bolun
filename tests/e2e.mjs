// Playwright UI E2E with a mocked Tauri bridge.
// Covers: first-run wizard (mic -> model -> test), mode select, shortcut
// recorder, recording state + timer, done transcript + Copy, pill states.
// Run: npm run build && node tests/e2e.mjs
import { chromium } from "playwright-core";
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { extname, join } from "node:path";

const CHROME_CANDIDATES = [
  process.env.CHROME_PATH,
  `${process.env.HOME}/.cache/ms-playwright/chromium-1255/chrome-linux64/chrome`,
  "/usr/bin/google-chrome",
  "/usr/bin/chromium",
  "/usr/bin/chromium-browser",
].filter(Boolean);
const executablePath = CHROME_CANDIDATES.find((p) => existsSync(p));
if (!executablePath) throw new Error("No Chrome/Chromium found for E2E");

const MIME = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css" };
const server = createServer(async (req, res) => {
  const path = req.url === "/" ? "/index.html" : req.url.split("?")[0];
  try {
    const data = await readFile(join("dist", path));
    res.writeHead(200, { "content-type": MIME[extname(path)] ?? "application/octet-stream" });
    res.end(data);
  } catch { res.writeHead(404); res.end(); }
});
await new Promise((r) => server.listen(0, r));
const base = `http://127.0.0.1:${server.address().port}`;

const MOCK = `
window.__calls = [];
window.__handlers = {};
window.__callbacks = {};
let __cbId = 0;
const settings = { shortcut:"Ctrl+Alt+D", model_id:"base-q5", language:"bn",
  type_at_cursor:true, copy_to_clipboard:true, ui_language:"bn", theme:"dark",
  voice_commands:true, mode:"hold", wizard_done:false };
let modelDownloaded = false;
window.__TAURI_INTERNALS__ = {
  transformCallback(cb) { const id = ++__cbId; window.__callbacks[id] = cb; return id; },
  metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
  async invoke(cmd, args) {
    window.__calls.push([cmd, args]);
    if (cmd === "get_info") return {
      settings, version: "0.1.2", mic_name: "Test Mic", shortcut_ok: true,
      active_shortcut: settings.shortcut, last_error: "", history: [],
      models: [{ id:"base-q5", name:"Base (quantized)", size_bytes:59707625,
        note_bn:"", note_en:"", recommended:false, downloaded:modelDownloaded }],
    };
    if (cmd === "save_settings") { Object.assign(settings, args.settings); return settings; }
    if (cmd === "download_model") { modelDownloaded = true;
      setTimeout(() => window.__emit("bolun://status", {state:"idle",message:"model-ready",text:null,level:0}), 50); return; }
    if (cmd === "mic_test") { setTimeout(() => {
      window.__emit("bolun://status", {state:"recording",message:"",text:null,level:0});
      window.__emit("bolun://level", {state:"recording",message:"1.0",text:null,level:0.5});
      window.__emit("bolun://status", {state:"done",message:"mic-ok",text:"mic-ok",level:0});
    }, 50); return; }
    if (cmd === "test_dictation") { setTimeout(() => {
      window.__emit("bolun://status", {state:"recording",message:"",text:null,level:0});
      window.__emit("bolun://status", {state:"transcribing",message:"",text:null,level:0});
      window.__emit("bolun://status", {state:"done",message:"",text:"আমি বাংলায় কথা বলছি",level:0});
    }, 50); return; }
    if (cmd === "plugin:event|listen") { window.__handlers[args.event] = args.handler; return 1; }
    if (cmd === "plugin:event|unlisten") return;
    return null;
  },
};
window.__emit = (event, payload) => {
  const id = window.__handlers[event];
  if (id && window.__callbacks[id]) window.__callbacks[id]({ event, payload, id: 1 });
};
`;

let passed = 0, failed = 0;
const check = (name, cond) => {
  if (cond) { passed++; console.log(`  ✓ ${name}`); }
  else { failed++; console.log(`  ✗ FAIL ${name}`); }
};

const browser = await chromium.launch({ executablePath, args: ["--no-sandbox"] });
const page = await browser.newPage();
page.on("pageerror", (e) => { failed++; console.log("  ✗ pageerror:", e.message); });
await page.addInitScript(MOCK);
await page.goto(base);
await page.waitForSelector("#wizard", { state: "visible" });

console.log("Wizard:");
check("wizard visible on first run", await page.isVisible("#wizard"));
check("default shortcut Ctrl+Alt+D", (await page.inputValue("#shortcut")) === "Ctrl+Alt+D");
check("hold mode default", (await page.inputValue("#mode")) === "hold");
check("test button disabled before model", await page.isDisabled("#wizTestBtn"));

await page.click("#wizMicBtn");
await page.waitForFunction(() => document.querySelector("#wiz1").textContent.includes("✅"));
check("step1 mic test verified", true);

await page.click("#firstRunBtn");
await page.waitForFunction(() => !document.querySelector("#wizTestBtn").disabled);
check("step2 model download enables test", true);
check("step2 checkmark", (await page.textContent("#wiz2")).includes("✅"));

await page.click("#wizTestBtn");
await page.waitForFunction(() => document.querySelector("#result").textContent.includes("বাংলায়"));
check("step3 test dictation shows Bangla text", true);
await page.waitForFunction(() => document.querySelector("#wizardDone").style.display === "block");
check("wizard complete banner", true);

console.log("Shortcut recorder + mode:");
await page.click("#recordShortcutBtn");
await page.keyboard.down("Control"); await page.keyboard.down("Alt");
await page.keyboard.press("k");
await page.keyboard.up("Alt"); await page.keyboard.up("Control");
check("recorder captured Ctrl+Alt+K", (await page.inputValue("#shortcut")) === "Ctrl+Alt+K");
await page.selectOption("#mode", "toggle");
await page.click("#saveBtn");
await page.waitForFunction(() =>
  window.__calls.some(([c, a]) => c === "save_settings" && a.settings.mode === "toggle" && a.settings.shortcut === "Ctrl+Alt+K"));
check("save persists mode+shortcut", true);

console.log("Recording states (shortcut simulation via events):");
await page.evaluate(() => window.__emit("bolun://status", { state: "recording", message: "", text: null, level: 0 }));
await page.waitForFunction(() => document.querySelector("#micBtn").classList.contains("recording"));
check("recording state visible", true);
await page.evaluate(() => window.__emit("bolun://status", { state: "recording", message: "keep-talking", text: null, level: 0 }));
check("keep-talking guard message", (await page.textContent("#status")).includes("বলতে থাকুন"));
await page.evaluate(() => window.__emit("bolun://status", { state: "done", message: "", text: "হ্যালো বিশ্ব", level: 0 }));
await page.waitForFunction(() => document.querySelector("#result").textContent.includes("হ্যালো"));
check("done transcript preview", true);

console.log("Pill:");
const pill = await browser.newPage();
pill.on("pageerror", (e) => { failed++; console.log("  ✗ pill pageerror:", e.message); });
await pill.addInitScript(MOCK);
await pill.goto(`${base}/pill.html`);
await pill.evaluate(() => window.__emit("bolun://status", { state: "recording", message: "", text: null, level: 0 }));
await pill.evaluate(() => window.__emit("bolun://level", { state: "recording", message: "2.5", text: null, level: 0.6 }));
check("pill timer shows elapsed", (await pill.textContent("#timer")).includes("2.5s"));
check("pill recording label", (await pill.textContent("#label")).includes("শুনছি"));
await pill.evaluate(() => window.__emit("bolun://status", { state: "done", message: "", text: "আমার লেখা", level: 0 }));
check("pill done preview", (await pill.textContent("#label")).includes("আমার লেখা"));
check("pill Copy button visible", await pill.isVisible("#copyBtn"));
await pill.click("#copyBtn");
await pill.waitForFunction(() =>
  window.__calls.some(([c, a]) => c === "copy_text" && a.text === "আমার লেখা"));
check("pill Copy copies transcript", true);

console.log("Hardening: rapid dictations, long recording, error states:");
let rapidOk = 0;
for (let i = 0; i < 20; i++) {
  await pill.evaluate((i) => {
    window.__emit("bolun://status", { state: "recording", message: "", text: null, level: 0 });
    window.__emit("bolun://level", { state: "recording", message: "60.0", text: null, level: 0.5 });
    window.__emit("bolun://status", { state: "transcribing", message: i % 3 ? "" : "queued:2", text: null, level: 0 });
    window.__emit("bolun://status", { state: "done", message: "", text: `লেখা ${i}`, level: 0 });
  }, i);
  const label = await pill.textContent("#label");
  if (label.includes(`লেখা ${i}`)) rapidOk++;
}
check("20 rapid dictations all preview", rapidOk === 20);
await pill.evaluate(() => window.__emit("bolun://status", { state: "recording", message: "", text: null, level: 0 }));
await pill.evaluate(() => window.__emit("bolun://level", { state: "recording", message: "61.5", text: null, level: 0.5 }));
check("long recording timer 61.5s", (await pill.textContent("#timer")).includes("61.5s"));
for (const [code, needle] of [["internal-error","বন্ধ হয়নি"],["mic-error","Microphone"],["no-speech","শোনা যায়নি"],["paste-failed","clipboard"]]) {
  await pill.evaluate((code) => window.__emit("bolun://status", { state: "error", message: code, text: null, level: 0 }), code);
  check(`error state ${code} visible`, (await pill.textContent("#label")).includes(needle));
}
await pill.evaluate(() => window.__emit("bolun://status", { state: "transcribing", message: "queued:3", text: null, level: 0 }));
check("queued count visible", (await pill.textContent("#label")).includes("3টা বাকি"));

await browser.close();
server.close();
console.log(`\nE2E: ${passed} passed, ${failed} failed`);
process.exit(failed ? 1 : 0);
