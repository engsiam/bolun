import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

const dot = document.getElementById("dot")!;
const label = document.getElementById("label")!;
const bars = [...document.querySelectorAll<HTMLElement>("#bars i")];

document.getElementById("stopBtn")!.addEventListener("click", () => invoke("toggle"));
document.getElementById("cancelBtn")!.addEventListener("click", () => invoke("cancel"));

listen<{ state: string; message: string; text: string | null }>("bolun://status", (e) => {
  const { state, message, text } = e.payload;
  dot.className = "dot" + (state === "transcribing" ? " busy" : state === "done" ? " done" : "");
  const ERR: Record<string, string> = {
    "no-speech": "কিছু শোনা যায়নি — আবার বলুন",
    "model-missing": "আগে ভয়েস মডেল download করুন",
    "no-mic": "Microphone পাওয়া যায়নি",
    "mic-error": "Microphone-এ সমস্যা হয়েছে",
    "busy": "একটু অপেক্ষা করুন, কাজ চলছে…",
    "no-sound": "শব্দ আসছে না — mic check করুন",
    "clipboard-failed": "Clipboard-এ রাখা যায়নি",
    "paste-failed": "Paste করা যায়নি — clipboard থেকে বসান",
    "shortcut-failed": "Shortcut কাজ করছে না — app খুলুন",
  };
  if (state === "recording")
    label.textContent = message === "no-sound" ? ERR["no-sound"] : "শুনছি… বলুন";
  else if (state === "transcribing") label.textContent = "লেখা তৈরি হচ্ছে…";
  else if (state === "done") label.textContent = text ? `✓ ${text}` : "✓ হয়ে গেছে";
  else if (state === "error")
    label.textContent = ERR[message] ?? `সমস্যা: ${message}`;
});

listen<{ level: number }>("bolun://level", (e) => {
  bars.forEach((bar, i) => {
    const wave = Math.sin(Date.now() / 130 + i * 0.9) * 0.35 + 0.65;
    bar.style.height = `${5 + Math.min(1, e.payload.level * 1.6) * 24 * wave}px`;
  });
});
