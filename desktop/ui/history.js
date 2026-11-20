// HISTORY: searchable, day-grouped transcripts with copy, delete and export.
(() => {
  const { el } = GF;
  const PAGE = 50;
  const state = { query: "", kind: "", entries: [], total: 0 };

  // Segment times are offsets from the start of the recording; tolerate
  // absolute epoch milliseconds as well.
  const segOffset = (entry, ms) => (ms > 1e11 && entry.started_ms ? ms - entry.started_ms : ms);

  function segments(entry) {
    return el("div", { class: "segments" },
      ...entry.segments.map((s) =>
        el("div", { class: "seg" },
          el("span", { class: "t", text: `[${GF.clock(segOffset(entry, s.start_ms))}]` }),
          el("span", { text: s.text }))));
  }

  // Shared with HOME and MEETINGS.
  GF.renderEntry = (entry, onChange) => {
    const when = GF.entryTime(entry);
    const isMeeting = entry.kind === "meeting";
    const hasSegments = Array.isArray(entry.segments) && entry.segments.length > 0;
    const card = el("article", { class: "entry" });
    const acts = el("div", { class: "acts" });

    const copy = el("button", { class: "link", text: "COPY" });
    copy.onclick = async () => {
      try {
        await GF.call("history_copy", { id: entry.id });
        copy.textContent = "COPIED";
      } catch (err) {
        copy.textContent = GF.isMissing(err) ? "COPY UNAVAILABLE" : "COPY FAILED";
      }
      setTimeout(() => (copy.textContent = "COPY"), 1200);
    };
    acts.append(copy);

    if (hasSegments) {
      const toggle = el("button", { class: "link", text: "TIMESTAMPS" });
      toggle.onclick = () => {
        const open = card.classList.toggle("open");
        const existing = card.querySelector(".segments");
        if (open && !existing) card.insertBefore(segments(entry), acts);
        if (!open && existing) existing.remove();
        toggle.textContent = open ? "HIDE TIMESTAMPS" : "TIMESTAMPS";
      };
      acts.append(toggle);
    }

    const del = el("button", { class: "link", text: "DELETE" });
    del.onclick = () => {
      acts.replaceChildren(
        el("span", { class: "problem", text: "Delete this transcript? It can't be recovered." }),
        el("button", {
          class: "link", text: "YES, DELETE",
          onclick: async () => {
            try {
              await GF.call("history_delete", { id: entry.id });
              card.remove();
              if (onChange) onChange();
            } catch (err) {
              acts.replaceChildren(el("span", { class: "problem", text: `Couldn't delete: ${err}` }));
            }
          },
        }),
        el("button", { class: "link", text: "KEEP", onclick: () => onChange && onChange() }),
      );
    };
    acts.append(del);

    const meta = [
      el("span", { class: "kind", text: isMeeting ? "MEETING" : "DICTATION" }),
      el("span", { text: when ? GF.timeOfDay(when) : "time unknown" }),
      entry.words ? el("span", { text: `${GF.num(entry.words)} words` }) : null,
      entry.audio_ms ? el("span", { text: GF.clock(entry.audio_ms) }) : null,
    ];
    card.append(...[
      el("div", { class: "meta" }, meta),
      isMeeting && entry.title ? el("div", { class: "label", text: entry.title }) : null,
      el("div", { class: "text", text: entry.text || "" }),
      acts,
    ].filter(Boolean));
    return card;
  };

  async function load(reset) {
    const list = document.getElementById("history-list");
    const more = document.getElementById("history-more");
    if (reset) state.entries = [];
    let page;
    try {
      page = await GF.call("history_query", {
        query: state.query || null,
        kind: state.kind || null,
        offset: state.entries.length,
        limit: PAGE,
      });
    } catch (err) {
      more.hidden = true;
      if (GF.isMissing(err)) {
        return GF.unavailable(list, "Full history isn't available in this version yet. Recent dictations are in the menu-bar menu.");
      }
      return GF.unavailable(list, `Couldn't load history: ${err}`);
    }
    state.entries = state.entries.concat(page.entries);
    state.total = page.total;
    render();
    more.hidden = state.entries.length >= state.total;
  }

  function render() {
    const list = document.getElementById("history-list");
    if (!state.entries.length) {
      const text = state.query
        ? `No transcripts match "${state.query}".`
        : "No transcripts yet. Hold your shortcut and speak, or start meeting notes.";
      list.replaceChildren(el("div", { class: "empty", text }));
      return;
    }
    const nodes = [];
    let day = null;
    for (const entry of state.entries) {
      const label = GF.dayLabel(GF.entryTime(entry));
      if (label !== day) {
        day = label;
        nodes.push(el("div", { class: "day", text: label }));
      }
      nodes.push(GF.renderEntry(entry, () => load(true)));
    }
    list.replaceChildren(...nodes);
  }

  let timer = null;
  document.getElementById("history-search").addEventListener("input", (e) => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      state.query = e.target.value.trim();
      load(true);
    }, 250);
  });
  for (const chip of document.querySelectorAll(".chip")) {
    chip.addEventListener("click", () => {
      for (const c of document.querySelectorAll(".chip")) c.setAttribute("aria-pressed", String(c === chip));
      state.kind = chip.dataset.kind;
      load(true);
    });
  }
  document.getElementById("history-more").onclick = () => load(false);

  const msg = document.getElementById("history-msg");
  async function exportAs(format) {
    try {
      const { path } = await GF.call("history_export", { format });
      GF.say(msg, `Exported to ${path}`);
    } catch (err) {
      GF.say(msg, GF.isMissing(err) ? "Export isn't available in this version yet." : `Export failed: ${err}`, true);
    }
  }
  document.getElementById("export-json").onclick = () => exportAs("json");
  document.getElementById("export-md").onclick = () => exportAs("markdown");

  const clear = document.getElementById("history-clear");
  let armed = null;
  clear.onclick = async () => {
    if (!armed) {
      clear.textContent = "Confirm erase";
      GF.say(msg, "This erases every stored transcript on this Mac. Press again to confirm.", true);
      armed = setTimeout(() => {
        armed = null;
        clear.textContent = "Erase all";
        GF.say(msg, "");
      }, 5000);
      return;
    }
    clearTimeout(armed);
    armed = null;
    clear.textContent = "Erase all";
    await GF.call("menu_clear_history");
    GF.say(msg, "All history erased.");
    load(true);
  };

  GF.views.history = { show: () => load(true), refresh: () => load(true) };
})();
