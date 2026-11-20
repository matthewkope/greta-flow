// History & stats window: paged retrieval of every saved entry, usage stats,
// and full export. All data stays local; reads go through history_* commands.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const PAGE = 50;
// Minutes east of UTC, for day buckets that match this Mac's clock.
const tzOffsetMin = () => -new Date().getTimezoneOffset();

const $ = (id) => document.getElementById(id);
let offset = 0;
let total = 0;
let lastDay = null;
let lastExport = null;
let generation = 0;

function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

const pad = (n) => String(n).padStart(2, "0");
const dayKey = (d) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
const clock = (d) => `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
const fmtInt = (n) => Number(n || 0).toLocaleString();
function fmtDuration(ms) {
  const s = Math.round(ms / 1000);
  return s < 60 ? `${(ms / 1000).toFixed(1)}s` : `${Math.floor(s / 60)}m ${pad(s % 60)}s`;
}

function tile(value, label, cls) {
  const t = el("div", "tile" + (cls ? " " + cls : ""));
  t.appendChild(el("div", "v", value));
  t.appendChild(el("div", "k", label));
  return t;
}

async function renderStats() {
  let s;
  try {
    s = await invoke("history_stats", { tzOffsetMin: tzOffsetMin() });
  } catch (e) {
    $("tiles").replaceChildren(el("div", "empty", "stats unavailable"));
    return;
  }
  const days = (n) => `${n} ${n === 1 ? "day" : "days"}`;
  $("tiles").replaceChildren(
    tile(days(s.current_streak_days), "streak", s.current_streak_days ? "hot" : ""),
    tile(days(s.best_streak_days), "best streak"),
    tile(s.wpm == null ? "—" : Math.round(s.wpm), "words / min", "good"),
    tile(fmtInt(s.today_words), "words today"),
    tile(fmtInt(s.total_words), "total words"),
    tile(fmtInt(s.total_entries), "entries"),
  );
  const notes = [];
  if (s.wpm != null) {
    notes.push(`WPM: ${fmtInt(s.wpm_entries)} dictations over ${fmtDuration(s.wpm_audio_ms)} of recorded audio (pauses included).`);
  }
  if (s.legacy_entries) {
    notes.push(`${fmtInt(s.legacy_entries)} older entries have no recorded duration and are left out of WPM.`);
  }
  if (s.active_days) {
    notes.push(`${s.entries_per_active_day.toFixed(1)} entries per active day over ${days(s.active_days)}.`);
  }
  $("wpm-note").textContent = notes.join(" ");

  const max = Math.max(1, ...s.recent_days.map((d) => d.words));
  const chart = $("chart");
  chart.replaceChildren();
  s.recent_days.forEach((d, i) => {
    const b = el("div", "b");
    if (!d.words) b.classList.add("zero");
    else b.style.height = `${Math.max(4, Math.round((d.words / max) * 100))}%`;
    if (i === s.recent_days.length - 1) b.classList.add("today");
    b.title = `${d.date}: ${fmtInt(d.words)} words, ${d.entries} entries`;
    chart.appendChild(b);
  });
  $("axis-start").textContent = s.recent_days.length ? s.recent_days[0].date : "";
}

function entryNode(e) {
  const started = new Date(e.started_ms);
  const node = el("div", "entry");
  const meta = el("div", "meta");
  meta.appendChild(el("span", "when", clock(started)));
  meta.appendChild(el("span", "", e.kind));
  meta.appendChild(el("span", "", `${fmtInt(e.words)} words`));
  if (e.audio_ms != null) {
    meta.appendChild(el("span", "", fmtDuration(e.audio_ms)));
    if (e.audio_ms > 0 && e.kind === "dictation") {
      meta.appendChild(el("span", "", `${Math.round(e.words / (e.audio_ms / 60000))} wpm`));
    }
  } else if (e.legacy) {
    meta.appendChild(el("span", "", "no duration"));
  }
  if (e.app_bundle) meta.appendChild(el("span", "", e.app_bundle));
  const copy = el("span", "copy", "copy");
  copy.onclick = () => {
    invoke("history_copy_text", { text: e.text }).catch(() => {});
    copy.textContent = "copied!";
    setTimeout(() => { copy.textContent = "copy"; }, 1000);
  };
  meta.appendChild(copy);
  node.appendChild(meta);
  if (e.segments && e.segments.length) {
    const list = el("ul", "segs");
    for (const seg of e.segments) {
      const li = el("li");
      li.appendChild(el("span", "at", clock(new Date(e.started_ms + seg.start_ms))));
      li.appendChild(document.createTextNode(seg.text));
      list.appendChild(li);
    }
    node.appendChild(list);
  } else {
    node.appendChild(el("div", "text", e.text));
  }
  return node;
}

function currentQuery() {
  const text = $("search").value.trim();
  const kind = $("kind").value;
  return { offset, limit: PAGE, text: text || null, kind: kind || null };
}

async function loadPage(reset) {
  const mine = reset ? ++generation : generation;
  if (reset) {
    offset = 0;
    lastDay = null;
  }
  let page;
  try {
    page = await invoke("history_query", { query: currentQuery() });
  } catch (e) {
    if (mine !== generation) return;
    $("entries").replaceChildren(el("div", "empty", "history unavailable"));
    return;
  }
  if (mine !== generation) return; // a newer search replaced this one
  const list = $("entries");
  if (reset) list.replaceChildren();
  total = page.total;
  for (const e of page.entries) {
    const key = dayKey(new Date(e.started_ms));
    if (key !== lastDay) {
      lastDay = key;
      list.appendChild(el("div", "day", key));
    }
    list.appendChild(entryNode(e));
  }
  offset += page.entries.length;
  if (!total) list.replaceChildren(el("div", "empty", $("search").value || $("kind").value ? "no matching entries" : "no dictations yet"));
  $("count").textContent = total ? `showing ${fmtInt(offset)} of ${fmtInt(total)}` : "";
  $("more").style.display = offset < total ? "" : "none";
}

async function exportAll(format) {
  const status = $("export-status");
  status.className = "status";
  status.textContent = "exporting…";
  try {
    lastExport = await invoke("history_export", { format, tzOffsetMin: tzOffsetMin() });
    status.textContent = `saved ${lastExport}`;
    $("reveal").disabled = false;
  } catch (e) {
    status.className = "status err";
    status.textContent = `export failed: ${e}`;
  }
}

function refreshAll() {
  renderStats();
  loadPage(true);
}

let searchTimer = null;
$("search").addEventListener("input", () => {
  clearTimeout(searchTimer);
  searchTimer = setTimeout(() => loadPage(true), 200);
});
$("kind").addEventListener("change", () => loadPage(true));
$("more").onclick = () => loadPage(false);
$("export-json").onclick = () => exportAll("json");
$("export-md").onclick = () => exportAll("markdown");
$("reveal").onclick = () => {
  if (lastExport) invoke("history_reveal", { path: lastExport }).catch(() => {});
};

function showRetention(r) {
  $("limit-confirm").hidden = true;
  $("keep-all-label").hidden = !r.saving;
  $("keep-all-warning").hidden = !r.saving;
  $("keep-all").checked = r.limit == null;
  $("retention").textContent = !r.saving
    ? "History saving is off."
    : r.limit == null
      ? "Keeping all history."
      : `Keeping the newest ${r.limit} entries.`;
}
async function loadRetention() {
  try {
    showRetention(await invoke("history_retention"));
  } catch {}
}
async function setKeepAll(keepAll) {
  try {
    showRetention(await invoke("history_set_keep_all", { keepAll }));
  } catch {
    loadRetention();
  }
  refreshAll();
}
$("keep-all").addEventListener("change", (ev) => {
  if (ev.target.checked) {
    setKeepAll(true);
  } else {
    ev.target.checked = true;
    $("limit-confirm").hidden = false;
  }
});
$("limit-yes").onclick = () => setKeepAll(false);
$("limit-no").onclick = () => {
  $("limit-confirm").hidden = true;
};
loadRetention();

// "menu-updated" fires after each saved dictation and after history is cleared.
listen("menu-updated", refreshAll);
refreshAll();
