"use strict";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const KEYS = [
  ["1", ""], ["2", "ABC"], ["3", "DEF"],
  ["4", "GHI"], ["5", "JKL"], ["6", "MNO"],
  ["7", "PQRS"], ["8", "TUV"], ["9", "WXYZ"],
  ["*", ""], ["0", "+"], ["#", ""],
];
const DIAL_KEY = /^[0-9*#+]$/;
const DTMF_KEY = /^[0-9*#]$/;
const NUMBER_JUNK = /[^0-9+*#\s().-]/g;
const NUMBER_QUERY = /^[0-9\s()+.-]+$/;
const LONG_PRESS_MS = 450;
const MAX_LOG_LINES = 400;
const CONNECTION_LABELS = {
  usb: "over the USB cable",
  wifi: "over Wi-Fi",
  hotspot: "over the phone's hotspot",
  tailscale: "over Tailscale",
  address: "at the address you typed",
};
const CONNECTION_HELP = {
  automatic:
    "Connects to a phone paired without adb first. Otherwise uses the USB cable when it's plugged in, otherwise Tailscale, which works on any network including the phone's hotspot, then the hotspot or your Wi-Fi. On the same Wi-Fi it also finds a paired phone that has Wireless debugging on. It checks each connection first and reconnects by itself if call audio drops.",
  usb: "Plug the phone in and allow USB debugging. Most reliable, and it keeps the phone charged.",
  wifi:
    "Phone and Mac on the same network. Plug in the cable once and press Set up wireless (again after the phone restarts). Some routers keep devices apart; use the hotspot or Tailscale then.",
  hotspot:
    "Turn on the phone's hotspot and join it from the Mac's Wi-Fi menu. After the phone restarts, press Set up wireless once with the cable.",
  tailscale:
    "Install Tailscale on the phone and the Mac, signed in to the same account. Works on any network, including the phone's hotspot, and goes direct when both are on the same one. After the phone restarts, press Set up wireless once with the cable.",
  address: "Any address that reaches the phone's adb port (5555 unless you changed it).",
};
const LINK_TEXT = {
  connected: "Connected",
  connecting: "Connecting…",
  disconnected: "Connect",
  noPhone: "No phone",
};

const $ = (id) => document.getElementById(id);

function reportUiError(message) {
  invoke("report_ui_error", { message: String(message) }).catch((error) => {
    console.error("couldn't report a UI error", error);
  });
}

window.addEventListener("error", (event) => {
  reportUiError(`${event.message} (${event.filename}:${event.lineno})`);
});
window.addEventListener("unhandledrejection", (event) => {
  reportUiError(`Unhandled rejection: ${event.reason}`);
});

let state = null;
let history = [];
/** One row per contact number: { name, number, label, key, digits }. */
let contactRows = [];
let contactQuery = "";
let activeTab = "keypad";
let dtmfOpen = false;
let dtmfSent = "";
let toastTimer = null;
let clearArmed = null;
let audioOptions = null;

// ---------- talking to Rust ----------

/** Runs a command; failures are shown to the user and resolve to undefined. */
async function run(command, args) {
  try {
    return await invoke(command, args);
  } catch (error) {
    console.error(`${command} failed`, error);
    toast(String(error));
    return undefined;
  }
}

async function dial(number) {
  const dialled = await run("dial", { number });
  if (dialled !== undefined) {
    $("number").value = "";
  }
}

function sendDtmf(key) {
  dtmfSent = (dtmfSent + key).slice(-24);
  $("dtmf-display").textContent = dtmfSent;
  run("send_dtmf", { key });
}

async function loadHistory() {
  history = (await run("get_history")) ?? [];
  renderHistory();
}

async function loadContacts() {
  const contacts = (await run("get_contacts")) ?? [];
  contactRows = contacts.flatMap((contact) =>
    contact.numbers.map((entry) => ({
      name: contact.name,
      number: entry.number,
      label: entry.label,
      key: searchable(contact.name),
      digits: entry.number.replace(/\D/g, ""),
    })),
  );
  renderContacts();
}

// ---------- small helpers ----------

function el(tag, className = "", text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function icon(id) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  const use = document.createElementNS(ns, "use");
  use.setAttribute("href", `#${id}`);
  svg.append(use);
  return svg;
}

function toast(message) {
  const box = $("toast");
  box.textContent = message;
  box.classList.remove("hidden");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => box.classList.add("hidden"), 4500);
}

function clamp(value, low, high) {
  return Math.min(high, Math.max(low, value));
}

function pad(n) {
  return String(n).padStart(2, "0");
}

function formatDuration(ms) {
  const total = Math.max(0, Math.floor(ms / 1000));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  return hours ? `${hours}:${pad(minutes)}:${pad(seconds)}` : `${minutes}:${pad(seconds)}`;
}

/** Groups Indian mobile numbers as +91 98765 43210; leaves anything else as written. */
function formatNumber(raw) {
  if (!raw) return "";
  const compact = raw.replace(/[\s().-]/g, "");
  const indian = compact.match(/^(?:\+91|91)(\d{5})(\d{5})$/);
  if (indian) return `+91 ${indian[1]} ${indian[2]}`;
  const local = compact.match(/^(\d{5})(\d{5})$/);
  if (local) return `${local[1]} ${local[2]}`;
  return raw.trim();
}

function formatWhen(ms) {
  const date = new Date(ms);
  const now = new Date();
  if (date.toDateString() === now.toDateString()) {
    return date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  }
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (date.toDateString() === yesterday.toDateString()) return "Yesterday";
  return date.toLocaleDateString([], { day: "numeric", month: "short" });
}

function initials(name) {
  return name
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((word) => Array.from(word)[0].toUpperCase())
    .join("");
}

/** Lower case without accents, so "jose" finds "José". */
function searchable(text) {
  return text.normalize("NFD").replace(/\p{Diacritic}/gu, "").toLowerCase();
}

/** "today at 18:42", "yesterday" or "on 13 Oct". */
function syncedWhen(ms) {
  const when = formatWhen(ms);
  if (new Date(ms).toDateString() === new Date().toDateString()) return `today at ${when}`;
  return when === "Yesterday" ? "yesterday" : `on ${when}`;
}

// ---------- keypad ----------

function buildKeypad(container, onKey, { longPressPlus = false } = {}) {
  for (const [digit, letters] of KEYS) {
    const key = el("button", "key");
    key.append(el("span", "digit", digit), el("span", "letters", letters));
    if (longPressPlus && digit === "0") {
      let timer = null;
      let pressedLong = false;
      key.addEventListener("pointerdown", () => {
        pressedLong = false;
        timer = setTimeout(() => {
          pressedLong = true;
          onKey("+");
        }, LONG_PRESS_MS);
      });
      const cancel = () => clearTimeout(timer);
      key.addEventListener("pointerup", cancel);
      key.addEventListener("pointerleave", cancel);
      key.addEventListener("click", () => {
        if (!pressedLong) onKey("0");
      });
    } else {
      key.addEventListener("click", () => onKey(digit));
    }
    container.append(key);
  }
}

function appendDigit(key) {
  const input = $("number");
  input.value = (input.value + key).slice(0, 40);
}

function backspace() {
  const input = $("number");
  input.value = input.value.slice(0, -1);
}

function dialFromInput() {
  const number = $("number").value.trim();
  if (number) {
    dial(number);
    return;
  }
  // Like a phone: pressing call on an empty field brings back the last number.
  const last = history.find((record) => record.direction === "outgoing" && record.number);
  if (last) $("number").value = last.number;
}

// ---------- rendering ----------

function render() {
  if (!state) return;
  renderPhone();
  renderAudioLine();
  renderCall();
  renderNotice();
  renderContactsEmpty();
  renderContactsSettings();
}

function phoneDetail(s) {
  switch (s.link) {
    case "connected":
      return s.ownNumber ? formatNumber(s.ownNumber) : "Ready for calls";
    case "connecting":
      return "Connecting over Bluetooth…";
    case "noPhone":
      return "Pair it in System Settings › Bluetooth";
    default: {
      if (s.remoteCalls) return `Bluetooth is off · calls over ${s.remoteCalls}`;
      if (!s.retryAtMs) return "Not connected";
      const seconds = Math.max(0, Math.ceil((s.retryAtMs - Date.now()) / 1000));
      return `Not connected · retrying in ${seconds}s`;
    }
  }
}

function renderPhone() {
  const s = state;
  $("phone-name").textContent =
    s.phoneName ?? (s.link === "noPhone" ? "No phone paired" : "Looking for your phone…");
  $("phone-detail").textContent = phoneDetail(s);

  const pill = $("connect-button");
  pill.dataset.status = s.link;
  pill.disabled = s.link === "noPhone";
  pill.title = s.link === "connected" || s.link === "connecting" ? "Disconnect" : "Connect";
  $("link-text").textContent = LINK_TEXT[s.link] ?? s.link;

  const indicators = s.indicators;
  $("phone-status").classList.toggle("hidden", !indicators);
  if (indicators) {
    [...$("signal").children].forEach((bar, i) => {
      bar.classList.toggle("on", indicators.service && i < indicators.signal);
    });
    $("service").textContent = indicators.service ? s.operator ?? "" : "No service";
    $("roaming").classList.toggle("hidden", !indicators.roaming);
    const level = $("battery-level");
    level.className = `battery-level w${clamp(indicators.battery, 0, 5)}`;
    level.classList.toggle("low", indicators.battery <= 1);
    $("phone-status").title = `Signal ${indicators.signal}/5 · battery about ${indicators.battery * 20}%`;
  }

  const callable = canCall();
  $("call-button").disabled = !callable;
  $("redial").disabled = !callable;
  $("test-audio").disabled = s.link !== "connected";
  document.querySelectorAll(".history .call-back").forEach((button) => {
    button.disabled = !callable;
  });
}

/** Calls go over Bluetooth, or over call audio's connection while Bluetooth is off. */
function canCall() {
  return state?.link === "connected" || Boolean(state?.remoteCalls);
}

function renderNotice() {
  $("audio-notice").classList.toggle("hidden", state.callAudio.enabled);
}

/** One line about call audio, for the phone card and the call screen. */
function audioSummary() {
  const audio = state.callAudio;
  if (!audio.enabled) return { text: "Audio stays on your phone. Turn on Mac call audio in Settings.", active: false };
  const status = audio.state;
  switch (status.kind) {
    case "connecting":
      return { text: status.step, active: true };
    case "ready":
      return { text: `Mac audio is ready over ${status.via}; it starts when the call connects.`, active: true };
    case "live":
      return { text: `Talking through this Mac, over ${status.via}.`, active: true };
    case "failed":
      return { text: status.message, active: false, problem: true };
    default: {
      const how = CONNECTION_LABELS[audioOptions?.settings.connectionMode];
      return { text: how ? `Mac audio turns on with each call, ${how}.` : "Mac audio turns on with each call.", active: false };
    }
  }
}

function renderAudioLine() {
  const line = $("audio-line");
  line.classList.toggle("hidden", !state.callAudio.enabled);
  if (!state.callAudio.enabled) return;
  const summary = audioSummary();
  const warning = state.callAudio.warning;
  $("audio-line-text").textContent = warning ? `${summary.text} ${warning}` : summary.text;
  line.classList.toggle("problem", Boolean(summary.problem || warning));
  line.classList.toggle("live", state.callAudio.state.kind === "live");
  $("audio-line-toggle").textContent = audioRunning() ? "Stop" : "Start";
}

function callStatusText(call) {
  if (call.onHold) return "On hold";
  switch (call.phase) {
    case "ringing":
      return "Incoming call";
    case "dialing":
      return "Calling…";
    case "alerting":
      return "Ringing…";
    default:
      return call.answeredAtMs ? formatDuration(Date.now() - call.answeredAtMs) : "Connected";
  }
}

function renderCall() {
  const call = state.call;
  $("call-screen").classList.toggle("hidden", !call);
  if (!call) {
    dtmfOpen = false;
    dtmfSent = "";
    return;
  }

  const number = call.number ? formatNumber(call.number) : "";
  $("caller-name").textContent = call.name || number || "Unknown number";
  $("caller-number").textContent = call.name ? number : "";
  const avatar = $("caller-avatar");
  if (call.name) avatar.replaceChildren(initials(call.name));
  else avatar.replaceChildren(icon("i-call"));
  $("call-status").textContent = callStatusText(call);

  const ringing = call.phase === "ringing";
  const active = call.phase === "active";
  $("incoming-buttons").classList.toggle("hidden", !ringing);
  $("active-buttons").classList.toggle("hidden", ringing);
  $("call-tools").classList.toggle("hidden", ringing);
  // Keypad tones and hold go over Bluetooth only.
  const bluetooth = state.link === "connected";
  const needsBluetooth = bluetooth ? "" : "Needs Bluetooth; use the phone's screen for this";
  $("tool-keypad").disabled = !active || !bluetooth;
  $("tool-keypad").title = needsBluetooth;
  $("tool-keypad").classList.toggle("on", dtmfOpen);
  $("tool-hold").disabled = !active || !bluetooth;
  $("tool-hold").title = needsBluetooth;
  $("tool-hold").classList.toggle("on", call.onHold);
  $("tool-hold-label").textContent = call.onHold ? "Resume" : "Hold";
  const showDtmf = dtmfOpen && active;
  $("dtmf").classList.toggle("hidden", !showDtmf);
  $("call-screen").classList.toggle("dtmf-open", showDtmf);
  $("dtmf-display").textContent = dtmfSent;

  const waiting = state.waiting;
  $("waiting").classList.toggle("hidden", !waiting);
  if (waiting) {
    $("waiting-number").textContent =
      waiting.name || (waiting.number ? formatNumber(waiting.number) : "Unknown number");
  }

  const macAudio = $("tool-mac-audio");
  const running = audioRunning();
  macAudio.disabled = !state.callAudio.enabled;
  macAudio.classList.toggle("on", running);
  macAudio.setAttribute("aria-pressed", String(running));

  const audioLive = state.callAudio.state.kind === "live";
  const muted = audioLive && state.callAudio.micMuted;
  const mute = $("tool-mute");
  mute.disabled = !audioLive;
  mute.title = audioLive ? "" : "Mute works while the call's audio is on this Mac";
  mute.classList.toggle("on", muted);
  mute.setAttribute("aria-pressed", String(muted));
  $("tool-mute-icon").setAttribute("href", muted ? "#i-mic-off" : "#i-mic");
  $("tool-mute-label").textContent = muted ? "Muted" : "Mute";

  const summary = audioSummary();
  const warning = state.callAudio.warning;
  const hint = muted ? "Muted: the caller can't hear you." : summary.text;
  $("call-hint").textContent = warning ? `${hint} ${warning}` : hint;
}

function audioRunning() {
  return ["connecting", "ready", "live"].includes(state?.callAudio.state.kind);
}

function outcomeText(record) {
  switch (record.outcome) {
    case "answered": {
      const way = record.direction === "outgoing" ? "Outgoing" : "Incoming";
      return `${way} · ${formatDuration(record.durationSecs * 1000)}`;
    }
    case "missed":
      return "Missed";
    case "declined":
      return "Declined";
    default:
      return "No answer";
  }
}

function historyItem(record) {
  const missed = record.outcome === "missed";
  const item = el("li", missed ? "missed" : "");
  const direction = el("span", "direction");
  direction.append(icon(record.direction === "outgoing" ? "i-outgoing" : missed ? "i-missed" : "i-incoming"));

  const who = el("div", "who");
  who.append(
    el("div", "label", record.name || formatNumber(record.number) || "Unknown number"),
    el("div", "meta", outcomeText(record)),
  );

  const back = el("button", "icon-button call-back");
  back.title = "Call back";
  back.append(icon("i-call"));
  back.disabled = !record.number || !canCall();
  back.addEventListener("click", (event) => {
    event.stopPropagation();
    dial(record.number);
  });

  item.addEventListener("click", () => {
    if (!record.number) return;
    $("number").value = record.number;
    switchTab("keypad");
  });
  item.append(direction, who, el("span", "when", formatWhen(record.startedAtMs)));
  if (record.number && !record.name) {
    const add = el("button", "icon-button add-contact");
    add.title = "Add to contacts";
    add.append(icon("i-person-add"));
    add.addEventListener("click", (event) => {
      event.stopPropagation();
      openAddContact(record.number);
    });
    item.append(add);
  }
  item.append(back);
  return item;
}

function openAddContact(number = "") {
  $("new-contact-name").value = "";
  $("new-contact-number").value = number;
  $("add-contact-result").classList.add("hidden");
  $("add-contact").showModal();
  (number ? $("new-contact-name") : $("new-contact-number")).focus();
}

async function submitAddContact(event) {
  event.preventDefault();
  const button = $("add-contact-open");
  const result = $("add-contact-result");
  button.disabled = true;
  result.classList.remove("hidden", "problem");
  result.textContent = "Opening New Contact on your phone…";
  try {
    result.textContent = await invoke("add_contact", {
      contact: { name: $("new-contact-name").value, number: $("new-contact-number").value },
    });
  } catch (error) {
    console.error("add_contact failed", error);
    result.textContent = String(error);
    result.classList.add("problem");
  } finally {
    button.disabled = false;
  }
}

function renderHistory() {
  $("history").replaceChildren(...history.map(historyItem));
  $("history-empty").classList.toggle("hidden", history.length > 0);
  $("clear-history").disabled = history.length === 0;
}

/** A number-looking query searches numbers; anything else, every word of the name. */
function matchingContacts() {
  const query = contactQuery.trim();
  if (!query) return contactRows;
  if (NUMBER_QUERY.test(query)) {
    const digits = query.replace(/\D/g, "");
    return digits ? contactRows.filter((row) => row.digits.includes(digits)) : contactRows;
  }
  const words = searchable(query).split(/\s+/);
  return contactRows.filter((row) => words.every((word) => row.key.includes(word)));
}

function contactItem(row) {
  const item = el("li");
  const number = formatNumber(row.number);
  const who = el("div", "who");
  who.append(el("div", "label", row.name), el("div", "meta", row.label ? `${row.label} · ${number}` : number));

  const call = el("button", "icon-button call-back");
  call.title = `Call ${row.name}`;
  call.append(icon("i-call"));
  call.disabled = !canCall();
  call.addEventListener("click", (event) => {
    event.stopPropagation();
    dial(row.number);
  });

  item.addEventListener("click", () => {
    $("number").value = row.number;
    switchTab("keypad");
  });
  item.append(el("span", "initials", initials(row.name)), who, call);
  return item;
}

function renderContacts() {
  const rows = matchingContacts();
  $("contacts").replaceChildren(...rows.map(contactItem));
  renderContactsEmpty(rows.length);
}

function renderContactsEmpty(shown = matchingContacts().length) {
  const view = state?.contacts;
  const text = contactsEmptyText(view, shown);
  $("contacts-empty").classList.toggle("hidden", !text);
  $("contacts-empty-text").textContent = text ?? "";
  const canSync = Boolean(view?.enabled && !view.syncing && state.link === "connected" && !contactRows.length);
  $("contacts-sync").classList.toggle("hidden", !canSync);
  $("contact-search").classList.toggle("hidden", !contactRows.length);
}

function contactsEmptyText(view, shown) {
  if (contactRows.length) return shown ? null : `No contacts match “${contactQuery.trim()}”.`;
  if (!view) return null;
  if (!view.enabled) return "Contacts are off. Turn them on in Settings to see who's calling.";
  if (view.syncing) return "Getting contacts from the phone…";
  if (view.problem) return view.problem;
  if (state.link !== "connected") return "Connect to the phone to get its contacts.";
  return view.syncedAtMs ? "The phone didn't share any contacts." : "Contacts sync when the phone connects.";
}

function renderContactsSettings() {
  const view = state?.contacts;
  if (!view) return;
  $("use-contacts").checked = view.enabled;
  $("sync-contacts").disabled = !view.enabled || view.syncing || state.link !== "connected";
  const status = $("contacts-status");
  status.textContent = contactsStatusText(view);
  status.classList.toggle("warn", Boolean(view.enabled && view.problem && !view.syncing));
}

function contactsStatusText(view) {
  if (!view.enabled) return "Off: calls show numbers only.";
  if (view.syncing) return "Getting contacts from the phone…";
  if (view.problem) return view.problem;
  if (!view.syncedAtMs) return "Not synced yet. Contacts sync when the phone connects.";
  const count = view.count === 1 ? "1 contact" : `${view.count} contacts`;
  return `${count} from the phone, synced ${syncedWhen(view.syncedAtMs)}.`;
}

function appendLog(line) {
  const panel = $("tab-log");
  const atBottom = panel.scrollTop + panel.clientHeight >= panel.scrollHeight - 24;
  const item = el("li", line.level);
  const time = new Date(line.atMs).toLocaleTimeString([], { hour12: false });
  item.append(el("time", "", time), el("span", "", line.message));
  const list = $("log");
  list.append(item);
  while (list.children.length > MAX_LOG_LINES) list.firstElementChild.remove();
  if (atBottom) panel.scrollTop = panel.scrollHeight;
}

function switchTab(name) {
  activeTab = name;
  document.querySelectorAll(".tabs button").forEach((button) => {
    button.classList.toggle("active", button.dataset.tab === name);
  });
  document.querySelectorAll(".tab-panel").forEach((panel) => {
    panel.classList.toggle("active", panel.id === `tab-${name}`);
  });
  if (name === "log") $("tab-log").scrollTop = $("tab-log").scrollHeight;
  if (name === "contacts" && contactRows.length) $("contact-search").focus();
}

function renderPhoneSelect() {
  const select = $("phone-select");
  const phones = state?.phones ?? [];
  const options = phones.map((phone) => {
    const option = el("option", "", phone.handsFreeGateway ? phone.name : `${phone.name} (calls not offered)`);
    option.value = phone.address;
    option.selected = phone.address === state.phoneAddress;
    return option;
  });
  if (!options.length) {
    const none = el("option", "", "No paired phones");
    none.disabled = true;
    options.push(none);
  }
  select.replaceChildren(...options);
  select.disabled = !phones.length;
}

// ---------- settings ----------

async function openSettings() {
  renderPhoneSelect();
  $("auto-connect").checked = state?.autoConnect ?? true;
  $("audio-result").classList.add("hidden");
  $("settings").showModal();
  await loadAudioOptions();
}

async function loadAudioOptions() {
  const options = await run("get_audio_options");
  if (!options) return;
  audioOptions = options;
  renderAudioSettings();
  if (state) render();
}

/** "System default" first; a saved device that's unplugged stays listed so it isn't silently lost. */
function deviceOptions(devices, selected) {
  const choices = [el("option", "", "System default")];
  choices[0].value = "";
  for (const device of devices) {
    const option = el("option", "", device.name);
    option.value = device.id;
    choices.push(option);
  }
  if (selected && !devices.some((device) => device.id === selected)) {
    const missing = el("option", "", "Saved device (not connected)");
    missing.value = selected;
    choices.push(missing);
  }
  for (const option of choices) option.selected = option.value === (selected ?? "");
  return choices;
}

function renderAudioSettings() {
  if (!audioOptions) return;
  const { settings, adbPath, microphones, speakers } = audioOptions;
  $("call-audio").checked = settings.enabled;
  $("call-audio-fields").classList.toggle("disabled", !settings.enabled);
  $("connection-mode").value = settings.connectionMode;
  $("address-field").classList.toggle("hidden", settings.connectionMode !== "address");
  if (document.activeElement !== $("custom-address")) {
    $("custom-address").value = settings.customAddress ?? "";
  }
  let help = CONNECTION_HELP[settings.connectionMode] ?? "";
  if (settings.wifiAddress && ["wifi", "automatic"].includes(settings.connectionMode)) {
    help += ` Saved phone address: ${settings.wifiAddress}.`;
  }
  $("connection-help").textContent = help;
  $("microphone").replaceChildren(...deviceOptions(microphones, settings.microphone));
  $("speaker").replaceChildren(...deviceOptions(speakers, settings.speaker));
  $("mute-phone-mic").checked = settings.mutePhoneMic;
  $("mute-phone-sound").checked = settings.mutePhoneSound;
  $("remote-calls").checked = settings.remoteCalls;
  $("ringtone").checked = settings.ringtone;
  $("ringtone-fields").classList.toggle("disabled", !settings.ringtone);
  $("ringer-device").replaceChildren(...deviceOptions(speakers, settings.ringerDevice));
  $("adb-status").textContent = adbPath
    ? `Works with Android 13 or later, with USB debugging on. adb: ${adbPath}`
    : "adb isn't installed on this Mac. Install it with: brew install android-platform-tools";
  for (const id of ["set-up-wireless", "restart-adb"]) $(id).disabled = !adbPath;
  $("check-phone").disabled = !adbPath && !settings.pairedPhone;
  for (const id of ["pairing-field", "pair-phone"]) $(id).classList.toggle("hidden", Boolean(settings.pairedPhone));
  for (const id of ["paired-phone", "forget-phone"]) $(id).classList.toggle("hidden", !settings.pairedPhone);
  $("paired-phone").textContent = settings.pairedPhone ? `Paired without adb: ${settings.pairedPhone}` : "";
}

function chosenAudioSettings() {
  return {
    enabled: $("call-audio").checked,
    connectionMode: $("connection-mode").value,
    customAddress: $("custom-address").value.trim() || null,
    wifiAddress: audioOptions?.settings.wifiAddress ?? null,
    microphone: $("microphone").value || null,
    speaker: $("speaker").value || null,
    mutePhoneMic: $("mute-phone-mic").checked,
    mutePhoneSound: $("mute-phone-sound").checked,
    ringtone: $("ringtone").checked,
    ringerDevice: $("ringer-device").value || null,
    remoteCalls: $("remote-calls").checked,
  };
}

async function saveAudioSettings() {
  try {
    await invoke("save_audio_settings", { settings: chosenAudioSettings() });
  } catch (error) {
    console.error("save_audio_settings failed", error);
    toast(String(error));
  }
  // Reload either way: shows the saved (normalised) values, or puts back the old ones.
  await loadAudioOptions();
}

/** Runs a call-audio action and shows its answer under the buttons. */
async function runAudioAction(command, button, args = {}) {
  const result = $("audio-result");
  button.disabled = true;
  result.classList.remove("hidden", "problem");
  result.textContent = "Working…";
  try {
    result.textContent = await invoke(command, args);
  } catch (error) {
    console.error(`${command} failed`, error);
    result.textContent = String(error);
    result.classList.add("problem");
  } finally {
    button.disabled = false;
  }
  if (["set_up_wireless", "pair_phone", "forget_paired_phone"].includes(command)) await loadAudioOptions();
}

async function copyLog() {
  const text = [...$("log").children]
    .map((line) => line.textContent.replace(/^(\S+)/, "$1 "))
    .join("\n");
  try {
    await navigator.clipboard.writeText(text);
    toast("Log copied");
  } catch (error) {
    console.error("clipboard write failed", error);
    toast("Couldn't copy the log; select it and press ⌘C instead.");
  }
}

// ---------- wiring ----------

function wireEvents() {
  document.querySelectorAll(".tabs button").forEach((button) => {
    button.addEventListener("click", () => switchTab(button.dataset.tab));
  });

  $("number").addEventListener("input", (event) => {
    event.target.value = event.target.value.replace(NUMBER_JUNK, "");
  });
  $("backspace").addEventListener("click", backspace);
  $("call-button").addEventListener("click", dialFromInput);
  $("redial").addEventListener("click", () => run("redial"));

  $("connect-button").addEventListener("click", () => {
    const linked = state?.link === "connected" || state?.link === "connecting";
    run(linked ? "disconnect" : "connect");
  });

  $("answer-button").addEventListener("click", () => run("answer"));
  $("decline-button").addEventListener("click", () => run("decline"));
  $("hangup-button").addEventListener("click", () => run("hang_up"));
  $("tool-hold").addEventListener("click", () => run("swap_calls"));
  const toggleMacAudio = () => run(audioRunning() ? "stop_call_audio" : "start_call_audio");
  $("tool-mac-audio").addEventListener("click", toggleMacAudio);
  $("tool-mute").addEventListener("click", () => {
    run("set_microphone_muted", { muted: !state.callAudio.micMuted });
  });
  $("audio-line-toggle").addEventListener("click", toggleMacAudio);
  $("tool-keypad").addEventListener("click", () => {
    dtmfOpen = !dtmfOpen;
    renderCall();
  });
  $("waiting-decline").addEventListener("click", () => run("decline_waiting"));
  $("waiting-swap").addEventListener("click", () => run("swap_calls"));
  $("waiting-end").addEventListener("click", () => run("end_and_accept_waiting"));

  $("open-audio-settings").addEventListener("click", openSettings);

  $("clear-history").addEventListener("click", async () => {
    const button = $("clear-history");
    if (!clearArmed) {
      button.textContent = "Click again to clear";
      clearArmed = setTimeout(() => {
        clearArmed = null;
        button.textContent = "Clear";
      }, 3000);
      return;
    }
    clearTimeout(clearArmed);
    clearArmed = null;
    button.textContent = "Clear";
    await run("clear_history");
  });

  $("test-audio").addEventListener("click", () => run("test_mac_audio"));
  $("copy-log").addEventListener("click", copyLog);

  $("contact-search").addEventListener("input", (event) => {
    contactQuery = event.target.value;
    renderContacts();
  });
  $("contacts-sync").addEventListener("click", () => run("sync_contacts"));
  $("new-contact").addEventListener("click", () => openAddContact());
  $("add-contact-form").addEventListener("submit", submitAddContact);
  $("add-contact-close").addEventListener("click", () => $("add-contact").close());
  $("sync-contacts").addEventListener("click", () => run("sync_contacts"));
  $("use-contacts").addEventListener("change", (event) => {
    run("set_contacts_enabled", { enabled: event.target.checked });
  });

  $("settings-button").addEventListener("click", openSettings);
  const audioFields = [
    "call-audio", "connection-mode", "custom-address", "microphone", "speaker", "mute-phone-mic",
    "mute-phone-sound", "remote-calls",
  ];
  for (const id of [...audioFields, "ringtone", "ringer-device"]) {
    $(id).addEventListener("change", saveAudioSettings);
  }
  $("preview-ringtone").addEventListener("click", () => run("preview_ringtone"));
  $("set-up-wireless").addEventListener("click", (event) => runAudioAction("set_up_wireless", event.currentTarget));
  const pairPhone = async () => {
    await runAudioAction("pair_phone", $("pair-phone"), { code: $("pairing-code").value });
    if (audioOptions?.settings.pairedPhone) $("pairing-code").value = "";
  };
  $("pair-phone").addEventListener("click", pairPhone);
  $("pairing-code").addEventListener("keydown", (event) => {
    if (event.key !== "Enter") return;
    // Enter would otherwise press the dialog's first button.
    event.preventDefault();
    pairPhone();
  });
  $("forget-phone").addEventListener("click", (event) => runAudioAction("forget_paired_phone", event.currentTarget));
  $("check-phone").addEventListener("click", (event) => runAudioAction("check_phone", event.currentTarget));
  $("restart-adb").addEventListener("click", (event) => runAudioAction("restart_adb", event.currentTarget));
  $("phone-select").addEventListener("change", (event) => {
    run("select_phone", { address: event.target.value });
  });
  $("auto-connect").addEventListener("change", (event) => {
    run("set_auto_connect", { enabled: event.target.checked });
  });
  $("refresh-phones").addEventListener("click", async () => {
    const phones = await run("refresh_phones");
    if (phones && state) {
      state.phones = phones;
      renderPhoneSelect();
    }
  });

  document.addEventListener("keydown", onKeyDown);
}

function onKeyDown(event) {
  if (event.metaKey || event.ctrlKey || event.altKey || document.querySelector("dialog[open]")) return;
  const call = state?.call;
  if (call) {
    if (call.phase === "active" && DTMF_KEY.test(event.key)) {
      event.preventDefault();
      sendDtmf(event.key);
    }
    return;
  }
  if (activeTab !== "keypad") return;
  if (document.activeElement === $("number")) {
    if (event.key === "Enter") {
      event.preventDefault();
      dialFromInput();
    }
    return;
  }
  if (DIAL_KEY.test(event.key)) {
    event.preventDefault();
    appendDigit(event.key);
  } else if (event.key === "Backspace") {
    event.preventDefault();
    backspace();
  } else if (event.key === "Enter") {
    event.preventDefault();
    dialFromInput();
  }
}

function tick() {
  if (!state) return;
  if (state.call?.phase === "active" && !state.call.onHold) {
    $("call-status").textContent = callStatusText(state.call);
  }
  if (state.link === "disconnected" && state.retryAtMs) {
    $("phone-detail").textContent = phoneDetail(state);
  }
}

async function init() {
  buildKeypad($("keypad"), appendDigit, { longPressPlus: true });
  buildKeypad($("dtmf-pad"), sendDtmf);
  wireEvents();

  // Listen first so nothing is missed, then fill in what happened before the window loaded.
  const earlyLines = [];
  let logReady = false;
  await listen("phone-state", (event) => {
    state = event.payload;
    render();
  });
  await listen("phone-log", (event) => {
    if (logReady) appendLog(event.payload);
    else earlyLines.push(event.payload);
  });
  await listen("history-changed", loadHistory);
  await listen("contacts-changed", loadContacts);

  const [snapshot, lines] = await Promise.all([run("get_state"), run("get_log")]);
  if (snapshot && !state) {
    state = snapshot;
    render();
  }
  const seen = new Set();
  for (const line of lines ?? []) {
    seen.add(`${line.atMs}|${line.message}`);
    appendLog(line);
  }
  for (const line of earlyLines) {
    if (!seen.has(`${line.atMs}|${line.message}`)) appendLog(line);
  }
  logReady = true;

  await loadHistory();
  await loadContacts();
  setInterval(tick, 1000);
  await run("window_ready");
  await loadAudioOptions();
}

init().catch((error) => {
  console.error("PhoneBridge window failed to start", error);
  reportUiError(`init failed: ${error}`);
  toast(`The window failed to start: ${error}`);
});
