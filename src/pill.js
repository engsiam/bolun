import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
const dot = document.getElementById("dot");
const label = document.getElementById("label");
const timer = document.getElementById("timer");
const copyBtn = document.getElementById("copyBtn");
const stopBtn = document.getElementById("stopBtn");
const bars = [...document.querySelectorAll("#bars i")];
let lastText = "";
stopBtn.addEventListener("click", () => invoke("toggle"));
document.getElementById("cancelBtn").addEventListener("click", () => invoke("cancel"));
copyBtn.addEventListener("click", async () => {
    if (!lastText)
        return;
    await invoke("copy_text", { text: lastText });
    copyBtn.textContent = "✓ Copied";
});
listen("bolun://status", (e) => {
    const { state, message, text } = e.payload;
    dot.className = "dot" + (state === "transcribing" ? " busy" : state === "done" ? " done" : "");
    const ERR = {
        "no-speech": "কিছু শোনা যায়নি — আবার বলুন",
        "model-missing": "আগে ভয়েস মডেল download করুন",
        "no-mic": "Microphone পাওয়া যায়নি",
        "mic-error": "Microphone-এ সমস্যা হয়েছে",
        "busy": "একটু অপেক্ষা করুন, কাজ চলছে…",
        "no-sound": "শব্দ আসছে না — mic check করুন",
        "clipboard-failed": "Clipboard-এ রাখা যায়নি — Copy চাপুন",
        "paste-failed": "Paste হয়নি — লেখা clipboard-এ আছে, Copy-ও করা যাবে",
        "shortcut-failed": "Shortcut কাজ করছে না — app খুলুন",
        "internal-error": "একটা সমস্যা হয়েছে, app বন্ধ হয়নি — আবার বলুন",
        "max-length": "সর্বোচ্চ সময় হয়ে গেছে — লেখা তৈরি হচ্ছে",
    };
    copyBtn.style.display = "none";
    copyBtn.textContent = "Copy";
    if (state === "recording") {
        stopBtn.style.display = "";
        label.textContent =
            message === "no-sound" ? ERR["no-sound"] :
                message === "keep-talking" ? "শুনছি… বলতে থাকুন" : message === "max-length" ? ERR["max-length"] : "🎙 শুনছি… বলুন";
    }
    else if (state === "transcribing") {
        timer.textContent = "";
        label.textContent = message.startsWith("queued:")
            ? `লেখা তৈরি হচ্ছে… (${message.slice(7)}টা বাকি)`
            : "লেখা তৈরি হচ্ছে…";
    }
    else if (state === "done") {
        timer.textContent = "";
        stopBtn.style.display = "none";
        if (message === "mic-ok") {
            label.textContent = "✓ Microphone ঠিক আছে, শব্দ আসছে";
        }
        else {
            lastText = text ?? "";
            label.textContent = text ? `✓ ${text}` : "✓ হয়ে গেছে";
            if (lastText)
                copyBtn.style.display = "";
        }
    }
    else if (state === "error") {
        timer.textContent = "";
        label.textContent = ERR[message] ?? `সমস্যা: ${message}`;
    }
    else if (state === "idle") {
        timer.textContent = "";
        stopBtn.style.display = "";
    }
});
listen("bolun://level", (e) => {
    const secs = parseFloat(e.payload.message);
    if (!Number.isNaN(secs))
        timer.textContent = `${secs.toFixed(1)}s`;
    bars.forEach((bar, i) => {
        const wave = Math.sin(Date.now() / 130 + i * 0.9) * 0.35 + 0.65;
        bar.style.height = `${5 + Math.min(1, e.payload.level * 1.6) * 24 * wave}px`;
    });
});
