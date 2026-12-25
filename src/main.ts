import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

interface Settings {
  shortcut: string; model_id: string; language: string;
  type_at_cursor: boolean; copy_to_clipboard: boolean;
  ui_language: string; theme: string; voice_commands: boolean;
}
interface Model {
  id: string; name: string; size_bytes: number; note_bn: string; note_en: string;
  recommended: boolean; downloaded: boolean;
}
interface HistoryEntry { text: string; language: string; at: number; duration_secs: number; }
interface AppInfo { settings: Settings; models: Model[]; history: HistoryEntry[]; version: string; mic_name: string | null; shortcut_ok: boolean; active_shortcut: string; last_error: string; }

const STR = {
  bn: {
    tagline: "বাংলায় বলুন, লেখা হয়ে যাবে — internet ছাড়াই",
    press: (s: string) => `যেকোনো app-এ <kbd>${s}</kbd> চেপে বলুন, আবার চাপলে লেখা বসে যাবে`,
    recording: "<b>শুনছি…</b> বলা শেষ হলে আবার shortcut চাপুন",
    transcribing: "<b>লেখা তৈরি হচ্ছে…</b>",
    done: "<b>হয়ে গেছে ✓</b>",
    modelMissing: "আগে নিচ থেকে একটা ভয়েস মডেল download করুন",
    noSpeech: "কিছু শোনা যায়নি — mic-এর কাছে বলুন",
    models: "ভয়েস মডেল (একবার download, তারপর offline)",
    modelsNote: "মডেল আপনার PC-তেই থাকে, কণ্ঠ কখনো internet-এ যায় না। Download-এর পর SHA-256 checksum যাচাই হয়।",
    recommended: "সুপারিশ", downloaded: "✓ আছে", download: "Download", use: "ব্যবহার করুন", inUse: "চলছে",
    settings: "সেটিংস", shortcut: "Global shortcut", shortcutHint: "যেমন Ctrl+Shift+Space",
    language: "বলার ভাষা", type: "Cursor-এ লিখে দাও", typeHint: "যে app-এ আছেন সেখানে সরাসরি লেখা বসবে",
    copy: "Clipboard-এও রাখো", voiceCmd: "ভয়েস কমান্ড",
    voiceCmdHint: "শেষে “দাঁড়ি”, “কমা”, “নতুন লাইন” বললে চিহ্ন বসবে",
    save: "Save", saved: "Save হয়েছে ✓", mic: (m: string) => `Microphone: ${m}`,
    history: "আগের লেখা", clear: "মুছুন", empty: "এখনো কিছু বলা হয়নি।",
    copyBtn: "Copy",
    firstRun: "Bolun কাজ করতে একটা ভয়েস মডেল লাগবে (একবার download, তারপর পুরো offline)।",
    firstRunBtn: "Base মডেল download করুন (60 MB, দ্রুত)",
    diag: "পরীক্ষা / Diagnostics", test: "🎙 ৩ সেকেন্ডের test", logs: "Log খুলুন",
    shortcutOk: (s: string) => `✅ Shortcut চালু: ${s}`,
    shortcutBad: "❌ Shortcut চালু হয়নি — অন্য app দখল করে আছে। নিচের mic button বা tray থেকে বলুন, অথবা settings-এ shortcut বদলান।",
    modelOk: "✅ ভয়েস মডেল আছে", modelBad: "❌ ভয়েস মডেল নেই — উপরে download করুন",
    micOk: (m: string) => `✅ Microphone: ${m}`, micBad: "❌ Microphone পাওয়া যায়নি",
    lastErr: (e: string) => `শেষ সমস্যা: ${e}`,
    busy: "একটু অপেক্ষা করুন, কাজ চলছে…", noSound: "শব্দ আসছে না — mic check করুন",
  },
  en: {
    tagline: "Speak Bangla, get text — fully offline",
    press: (s: string) => `In any app press <kbd>${s}</kbd>, speak, press again — text appears at your cursor`,
    recording: "<b>Listening…</b> press the shortcut again when done",
    transcribing: "<b>Transcribing…</b>",
    done: "<b>Done ✓</b>",
    modelMissing: "Download a voice model below first",
    noSpeech: "Nothing heard — speak closer to the mic",
    models: "Voice model (download once, then offline)",
    modelsNote: "The model stays on your PC; your voice never leaves it. Downloads are SHA-256 verified.",
    recommended: "Recommended", downloaded: "✓ Ready", download: "Download", use: "Use", inUse: "In use",
    settings: "Settings", shortcut: "Global shortcut", shortcutHint: "e.g. Ctrl+Shift+Space",
    language: "Dictation language", type: "Type at cursor", typeHint: "Text lands directly in the app you are using",
    copy: "Also copy to clipboard", voiceCmd: "Voice commands",
    voiceCmdHint: "End with “দাঁড়ি”, “কমা”, “নতুন লাইন” / “full stop” for punctuation",
    save: "Save", saved: "Saved ✓", mic: (m: string) => `Microphone: ${m}`,
    history: "History", clear: "Clear", empty: "Nothing dictated yet.",
    copyBtn: "Copy",
    firstRun: "Bolun needs a voice model (download once, then fully offline).",
    firstRunBtn: "Download Base model (60 MB, quick)",
    diag: "Test / Diagnostics", test: "🎙 3-second test", logs: "Open logs",
    shortcutOk: (s: string) => `✅ Shortcut active: ${s}`,
    shortcutBad: "❌ Shortcut could not register — another app owns it. Use the mic button/tray, or change it in settings.",
    modelOk: "✅ Voice model ready", modelBad: "❌ No voice model — download above",
    micOk: (m: string) => `✅ Microphone: ${m}`, micBad: "❌ No microphone found",
    lastErr: (e: string) => `Last error: ${e}`,
    busy: "Please wait, working…", noSound: "No sound coming in — check your mic",
  },
};

let info: AppInfo;
const $ = (id: string) => document.getElementById(id)!;
const t = () => STR[info.settings.ui_language === "en" ? "en" : "bn"];
const mb = (n: number) => `${(n / 1048576).toFixed(0)} MB`;

function render() {
  const s = info.settings, x = t();
  document.body.classList.toggle("light", s.theme === "light");
  $("tagline").textContent = x.tagline;
  $("langToggle").textContent = s.ui_language === "en" ? "বাংলা" : "English";
  $("themeToggle").textContent = s.theme === "light" ? "🌙" : "☀";
  $("status").innerHTML = x.press(s.shortcut);
  $("modelsTitle").textContent = x.models;
  $("modelsNote").textContent = x.modelsNote;
  $("settingsTitle").textContent = x.settings;
  $("shortcutLabel").textContent = x.shortcut;
  $("shortcutHint").textContent = x.shortcutHint;
  $("languageLabel").textContent = x.language;
  $("typeLabel").textContent = x.type;
  $("typeHint").textContent = x.typeHint;
  $("copyLabel").textContent = x.copy;
  $("voiceCmdLabel").textContent = x.voiceCmd;
  $("voiceCmdHint").textContent = x.voiceCmdHint;
  $("saveBtn").textContent = x.save;
  $("historyTitle").textContent = x.history;
  $("clearHistory").textContent = x.clear;
  $("micInfo").textContent = info.mic_name ? x.mic(info.mic_name) : "";
  ($("shortcut") as HTMLInputElement).value = s.shortcut;
  ($("language") as HTMLSelectElement).value = s.language;
  ($("typeAtCursor") as HTMLInputElement).checked = s.type_at_cursor;
  ($("copyClipboard") as HTMLInputElement).checked = s.copy_to_clipboard;
  ($("voiceCommands") as HTMLInputElement).checked = s.voice_commands;
  $("about").innerHTML =
    `Bolun v${info.version} · Md. Shohrab Hossain / <a href="https://infinisoftech.com">INFINISOFT TECHNOLOGY</a>` +
    ` · <a href="https://github.com/engsiam/bolun">github.com/engsiam/bolun</a> · MIT`;

  const anyModel = info.models.some((m) => m.downloaded);
  $("firstRun").style.display = anyModel ? "none" : "block";
  $("firstRunText").textContent = x.firstRun;
  $("firstRunBtn").textContent = x.firstRunBtn;
  $("diagTitle").textContent = x.diag;
  $("testBtn").textContent = x.test;
  $("logsBtn").textContent = x.logs;
  $("diag").innerHTML = [
    info.shortcut_ok ? x.shortcutOk(info.active_shortcut) : x.shortcutBad,
    anyModel ? x.modelOk : x.modelBad,
    info.mic_name ? x.micOk(info.mic_name) : x.micBad,
    info.last_error ? x.lastErr(info.last_error) : "",
  ].filter(Boolean).join("<br>");
  $("models").innerHTML = info.models.map((m) => `
    <div class="row">
      <div class="grow"><b>${m.name}</b> <span class="small">${mb(m.size_bytes)}</span>
        ${m.recommended ? `<span class="badge">${x.recommended}</span>` : ""}
        ${m.downloaded ? `<span class="badge ok">${x.downloaded}</span>` : ""}
        <div class="small">${s.ui_language === "en" ? m.note_en : m.note_bn}</div></div>
      ${m.downloaded
        ? `<button class="btn ${s.model_id === m.id ? "primary" : ""}" data-use="${m.id}" ${s.model_id === m.id ? "disabled" : ""}>${s.model_id === m.id ? x.inUse : x.use}</button>`
        : `<button class="btn primary" data-dl="${m.id}">${x.download}</button>`}
    </div>`).join("");
  document.querySelectorAll("[data-dl]").forEach((b) =>
    b.addEventListener("click", () => invoke("download_model", { modelId: (b as HTMLElement).dataset.dl })));
  document.querySelectorAll("[data-use]").forEach((b) =>
    b.addEventListener("click", async () => {
      info.settings.model_id = (b as HTMLElement).dataset.use!;
      await persist(); await refresh();
    }));

  $("history").innerHTML = info.history.length
    ? info.history.map((h, i) => `
      <div class="history-item"><div>${escapeHtml(h.text)}</div>
      <div class="small">${new Date(h.at * 1000).toLocaleString()} · ${h.duration_secs.toFixed(1)}s
      <button class="btn" data-copy="${i}" style="padding:2px 10px">${x.copyBtn}</button></div></div>`).join("")
    : `<p class="small">${x.empty}</p>`;
  document.querySelectorAll("[data-copy]").forEach((b) =>
    b.addEventListener("click", () =>
      invoke("copy_text", { text: info.history[Number((b as HTMLElement).dataset.copy)].text })));
}

const escapeHtml = (s: string) =>
  s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]!));

async function persist() {
  info.settings = await invoke("save_settings", { settings: info.settings });
}
async function refresh() {
  info = await invoke("get_info");
  render();
}

$("micBtn").addEventListener("click", () => invoke("toggle"));
$("testBtn").addEventListener("click", () => invoke("test_dictation"));
$("logsBtn").addEventListener("click", () => invoke("open_logs"));
$("firstRunBtn").addEventListener("click", () => invoke("download_model", { modelId: "base-q5" }));
$("saveBtn").addEventListener("click", async () => {
  info.settings.shortcut = ($("shortcut") as HTMLInputElement).value;
  info.settings.language = ($("language") as HTMLSelectElement).value;
  info.settings.type_at_cursor = ($("typeAtCursor") as HTMLInputElement).checked;
  info.settings.copy_to_clipboard = ($("copyClipboard") as HTMLInputElement).checked;
  info.settings.voice_commands = ($("voiceCommands") as HTMLInputElement).checked;
  try { await persist(); $("status").innerHTML = `<b>${t().saved}</b>`; }
  catch (e) { $("status").textContent = String(e); }
  setTimeout(render, 1600);
});
$("langToggle").addEventListener("click", async () => {
  info.settings.ui_language = info.settings.ui_language === "en" ? "bn" : "en";
  await persist(); render();
});
$("themeToggle").addEventListener("click", async () => {
  info.settings.theme = info.settings.theme === "light" ? "dark" : "light";
  await persist(); render();
});
$("clearHistory").addEventListener("click", async () => {
  await invoke("clear_history"); await refresh();
});

listen<{ state: string; message: string; text: string | null }>("bolun://status", (e) => {
  const { state, message, text } = e.payload;
  const x = t();
  $("micBtn").classList.toggle("recording", state === "recording");
  if (state === "recording") $("status").innerHTML = message === "no-sound" ? `<b>${x.noSound}</b>` : x.recording;
  else if (state === "transcribing") $("status").innerHTML = x.transcribing;
  else if (state === "done") {
    $("status").innerHTML = x.done;
    if (text) { const r = $("result"); r.style.display = "block"; r.textContent = text; }
    refresh();
  } else if (state === "downloading") {
    const p = $("dlProgress"); p.style.display = "block";
    ($("dlBar") as HTMLElement).style.width = `${message}%`;
    $("status").innerHTML = `<b>${message}%</b>`;
  } else if (state === "error") {
    $("status").textContent =
      message === "model-missing" ? x.modelMissing :
      message === "no-speech" ? x.noSpeech :
      message === "busy" ? x.busy : message;
    refresh();
  } else if (state === "idle") {
    $("dlProgress").style.display = "none";
    refresh();
  }
});
listen<{ level: number }>("bolun://level", (e) => {
  ($("levelBar") as HTMLElement).style.width = `${Math.min(100, e.payload.level * 140)}%`;
});

refresh();
