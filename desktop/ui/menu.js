// Shared helpers, tab routing and the Settings view.
const GF = (window.GF = { views: {} });
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

GF.call = (cmd, args) => invoke(cmd, args);

// A backend lane that hasn't landed yet rejects with "command … not found".
GF.isMissing = (err) => /not found|unknown command|not allowed/i.test(String(err));

GF.el = (tag, attrs = {}, ...children) => {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === undefined || v === null || v === false) continue;
    if (k === "class") node.className = v;
    else if (k === "text") node.textContent = v;
    else if (k.startsWith("on")) node.addEventListener(k.slice(2), v);
    else node.setAttribute(k, v === true ? "" : v);
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
};

GF.unavailable = (container, text) => {
  container.replaceChildren(GF.el("div", { class: "unavailable", text }));
};

GF.say = (node, text, isError) => {
  node.textContent = text || "";
  node.classList.toggle("err", !!isError);
};

// ---- time formatting (all local time) ----
const pad = (n) => String(n).padStart(2, "0");
GF.clock = (ms) => {
  const s = Math.max(0, Math.floor((ms || 0) / 1000));
  const h = Math.floor(s / 3600);
  const body = `${pad(Math.floor((s % 3600) / 60))}:${pad(s % 60)}`;
  return h ? `${h}:${body}` : body;
};
// Current UTC offset in minutes (east positive), as the history API expects.
GF.tzOffsetMin = () => -new Date().getTimezoneOffset();
GF.entryTime = (e) => e.started_ms || e.ended_ms || (e.ts ? e.ts * 1000 : 0);
GF.dayKey = (ms) => {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
};
GF.dayLabel = (ms) => {
  const key = GF.dayKey(ms);
  const now = Date.now();
  if (key === GF.dayKey(now)) return "TODAY";
  if (key === GF.dayKey(now - 86400000)) return "YESTERDAY";
  return new Date(ms)
    .toLocaleDateString(undefined, { weekday: "short", month: "short", day: "numeric", year: "numeric" })
    .toUpperCase();
};
GF.timeOfDay = (ms) =>
  new Date(ms).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
GF.num = (n) => (n === null || n === undefined ? "—" : Number(n).toLocaleString());

// ---- build flags (features.rs) ----
// Features that are off in this build stay hidden: their tabs, sections and
// other parts are marked data-feature="<flag>" and start out hidden in
// menu.html. boot.js calls GF.loadFeatures() before anything else renders.
const FEATURE_VIEWS = { meetings: "meeting_notes", dictionary: "personal_dictionary", spoken: "spoken_shortcuts" };
GF.features = { personal_dictionary: false, spoken_shortcuts: false, meeting_notes: false };
GF.loadFeatures = async () => {
  try {
    GF.features = await GF.call("app_features");
  } catch (_) {
    // Unknown: keep everything optional hidden.
  }
  for (const node of document.querySelectorAll("[data-feature]")) {
    node.hidden = !GF.features[node.dataset.feature];
  }
  // A section whose feature is off is removed, so GF.show() (including a
  // tray or #hash request for it) falls back to HOME.
  for (const [view, flag] of Object.entries(FEATURE_VIEWS)) {
    if (GF.features[flag]) continue;
    const section = document.getElementById(`view-${view}`);
    if (section) section.remove();
    delete GF.views[view];
  }
  return GF.features;
};

// ---- tabs ----
let current = "home";
GF.show = (name) => {
  if (!document.getElementById(`view-${name}`)) name = "home";
  const prev = GF.views[current];
  if (prev && prev.hide && name !== current) prev.hide();
  current = name;
  for (const tab of document.querySelectorAll(".tab")) {
    tab.setAttribute("aria-selected", String(tab.dataset.view === name));
  }
  for (const view of document.querySelectorAll(".view")) {
    view.hidden = view.id !== `view-${name}`;
  }
  const next = GF.views[name];
  if (next && next.show) next.show();
};
for (const tab of document.querySelectorAll(".tab")) {
  tab.addEventListener("click", () => GF.show(tab.dataset.view));
}

// ---- status line + settings (existing menu_state command) ----
async function renderStatus() {
  const s = await GF.call("menu_state");
  const status = document.getElementById("status");
  let model = "";
  try {
    model = (await GF.call("models_state")).active_label;
  } catch (_) {}
  status.textContent = s.has_engine ? `${s.status}${model ? " · " + model : ""}` : s.status;
  status.className = "status" + (s.has_engine ? "" : " warn");
  return s;
}

const indicator = document.getElementById("recording-indicator");
indicator.onchange = async () => {
  const error = document.getElementById("indicator-error");
  error.textContent = "";
  const enabled = indicator.checked;
  indicator.disabled = true;
  try {
    await GF.call("menu_set_recording_indicator", { enabled });
  } catch (err) {
    indicator.checked = !enabled;
    error.textContent = String(err);
  } finally {
    indicator.disabled = false;
  }
};

function renderShortcuts(s) {
  indicator.checked = s.show_recording_indicator;
  renderGroup("hotkeys", s.hold_shortcuts);
  renderGroup("tap-hotkey", [s.tap_shortcut]);
  const add = document.getElementById("hotkey-record");
  add.classList.toggle("disabled", !s.can_add_shortcut);
  add.querySelector(".label").textContent = s.can_add_shortcut ? "add shortcut…" : "max 3 shortcuts";
}

function renderGroup(id, shortcuts) {
  const hotkeys = document.getElementById(id);
  const removable = shortcuts.length > 1;
  hotkeys.replaceChildren(
    ...shortcuts.map((accel) =>
      GF.el(
        "div",
        { class: "item", onclick: () => GF.call("menu_change_hotkey", { accel }).catch(() => {}) },
        GF.el("span", { class: "bullet", text: "•" }),
        GF.el("span", { class: "label", text: accel === "Fn" ? "Fn  (🌐 Globe key)" : accel }),
        GF.el("span", { class: "note", text: "change" }),
        removable &&
          GF.el("span", {
            class: "note",
            text: "remove",
            onclick: (ev) => {
              ev.stopPropagation();
              GF.call("menu_remove_hotkey", { accel }).catch(() => {});
            },
          }),
      ),
    ),
  );
}

const MD_STATUS = { off: "Off.", active: "Watching for meeting apps.", unavailable: "Unavailable: needs macOS 14.2 or later." };
const MD_PERMISSION = {
  unknown: "", "not-determined": "Notifications: waiting for your answer.", denied: "Notifications: turned off in System Settings.",
  allowed: "Notifications: allowed.", unsupported: "Notifications: not available in this build.",
};
function renderDetect(d) {
  document.getElementById("md-enabled").checked = d.enabled;
  document.getElementById("md-inapp").checked = d.in_app_prompt;
  document.getElementById("md-status").textContent = `${MD_STATUS[d.status] || ""} ${d.enabled ? MD_PERMISSION[d.permission] || "" : ""}`.trim();
  const apps = document.getElementById("md-apps");
  apps.hidden = !d.enabled;
  apps.replaceChildren(...d.apps.map((a) => {
    const box = GF.el("input", { type: "checkbox" });
    box.checked = a.never_ask;
    box.onchange = async () => renderDetect(await GF.call("meeting_detect_never", { bundle: a.bundle, never: box.checked }));
    return GF.el("label", { class: "row" }, box, GF.el("span", { text: `Never ask for ${a.name}` }));
  }));
}
async function saveDetect() {
  renderDetect(await GF.call("meeting_detect_set", {
    enabled: document.getElementById("md-enabled").checked,
    inAppPrompt: document.getElementById("md-inapp").checked,
  }));
}
document.getElementById("md-enabled").onchange = saveDetect;
document.getElementById("md-inapp").onchange = saveDetect;

async function renderCompat(promise) {
  const box = document.getElementById("cp-enabled");
  const status = document.getElementById("cp-status");
  try {
    box.checked = await promise;
    status.textContent = box.checked ? "On. Applies from your next dictation." : "";
  } catch (err) {
    box.disabled = true;
    status.textContent = GF.isMissing(err) ? "Not available in this version." : `Couldn't read this setting: ${err}`;
  }
}
document.getElementById("cp-enabled").onchange = (e) =>
  renderCompat(GF.call("compatibility_paste_set", { enabled: e.target.checked }));

GF.views.settings = {
  async show() {
    renderShortcuts(await GF.call("menu_state"));
    if (GF.features.meeting_notes) renderDetect(await GF.call("meeting_detect_state"));
    renderCompat(GF.call("compatibility_paste_state"));
  },
  async refresh() {
    if (GF.features.meeting_notes) renderDetect(await GF.call("meeting_detect_state"));
  },
};

document.getElementById("hotkey-record").onclick = (e) => {
  if (e.currentTarget.classList.contains("disabled")) return;
  GF.call("menu_record_hotkey");
};
document.getElementById("setup").onclick = () => GF.call("menu_open_setup");
document.getElementById("reload").onclick = () => GF.call("menu_reload_config");
document.getElementById("quit").onclick = () => GF.call("menu_quit");

// Backend changes (model switched, dictation saved, shortcuts edited) refresh
// the status line and whatever view is open.
GF.refresh = async () => {
  const s = await renderStatus().catch(() => null);
  if (s && current === "settings") renderShortcuts(s);
  const view = GF.views[current];
  if (view && view.refresh) view.refresh();
};
listen("menu-updated", () => GF.refresh());
