// MEETINGS: user-started notes with a visible recording state and a
// transcript timestamped from captured audio. Nothing records on its own.
(() => {
  const { el } = GF;
  let visible = false;
  let poller = null;
  let busy = false;

  const SOURCES = {
    microphone:
      "Captures your microphone only. Other people's audio from Zoom, Teams or other apps isn't captured yet.",
  };

  function badge(active) {
    document.getElementById("rec-badge").hidden = !active;
  }

  function renderLive(s) {
    const box = document.getElementById("meeting-live");
    const active = !!s.active;
    badge(active);
    const button = el("button", {
      class: active ? "btn" : "btn rec",
      text: active ? "■ Stop & save" : "● Start meeting notes",
      disabled: busy,
      onclick: () => toggle(active),
    });
    const transcript = el("div", { class: "live-transcript" },
      ...(s.segments || []).map((seg) =>
        el("div", { class: "seg" },
          el("span", { class: "t", text: `[${GF.clock(seg.start_ms)}]` }),
          el("span", { text: seg.text }))));
    box.replaceChildren(
      el("div", { class: "recbox" + (active ? " live" : "") },
        el("div", { class: "recstate" },
          el("span", { class: "dot", "aria-hidden": "true" }),
          el("span", { text: active ? "RECORDING" : "NOT RECORDING" }),
          el("span", { class: "clock", text: GF.clock(active ? s.elapsed_ms : 0) })),
        el("p", { class: "consent", text: "Let everyone in the meeting know before you start recording." }),
        el("p", { class: "small", text: SOURCES[s.source] || `Captures: ${s.source || "unknown source"}.` }),
        s.error ? el("p", { class: "problem", text: s.error }) : null,
        el("div", { class: "row" }, button),
        active && !(s.segments || []).length
          ? el("p", { class: "small", text: "Transcript lines appear after each pause in speech." })
          : null,
        transcript),
    );
    transcript.scrollTop = transcript.scrollHeight;
  }

  async function renderSummary(s) {
    const box = document.getElementById("meeting-summary");
    let reason = s && s.summary ? s.summary.reason : null;
    if (!reason) {
      try {
        reason = (await GF.call("models_state")).summary.detail;
      } catch (_) {
        reason = "No summary model is available.";
      }
    }
    box.replaceChildren(
      el("div", { class: "item static" },
        el("span", { class: "bullet", text: "×" }),
        el("span", { class: "label", text: "Summaries and action items are off." }),
        el("span", { class: "note", text: "OFF" })),
      el("p", { class: "small", text: `${reason} Transcripts are still saved with timestamps.` }),
    );
  }

  async function renderPast() {
    const box = document.getElementById("meeting-list");
    try {
      const page = await GF.call("history_query", { query: { kind: "meeting", offset: 0, limit: 10 } });
      box.replaceChildren(
        ...(page.entries.length
          ? page.entries.map((e) => GF.renderEntry(e, renderPast))
          : [el("div", { class: "empty", text: "No saved meetings yet." })]),
      );
    } catch (err) {
      if (GF.isMissing(err)) return GF.unavailable(box, "Saved meetings aren't available in this version yet.");
      GF.unavailable(box, `Couldn't load meetings: ${err}`);
    }
  }

  async function poll() {
    let s;
    try {
      s = await GF.call("meeting_state");
    } catch (err) {
      badge(false);
      if (!visible) return;
      if (GF.isMissing(err)) {
        GF.unavailable(document.getElementById("meeting-live"),
          "Meeting notes aren't available in this version yet. When they are, you'll start and stop each recording here, with a visible recording light.");
      } else {
        GF.unavailable(document.getElementById("meeting-live"), `Couldn't read meeting state: ${err}`);
      }
      renderSummary(null);
      return null;
    }
    if (visible) renderLive(s);
    return s;
  }

  async function toggle(active) {
    busy = true;
    try {
      if (active) {
        await GF.call("meeting_stop");
        renderPast();
      } else {
        await GF.call("meeting_start");
      }
    } catch (err) {
      const box = document.getElementById("meeting-live");
      box.append(el("p", { class: "problem", text: String(err) }));
    } finally {
      busy = false;
      poll();
    }
  }

  function schedule() {
    clearInterval(poller);
    // Fast while the tab is open (live clock); slow otherwise for the badge.
    poller = setInterval(poll, visible ? 1000 : 5000);
  }

  GF.views.meetings = {
    async show() {
      visible = true;
      schedule();
      const s = await poll();
      if (s) renderSummary(s);
      renderPast();
    },
    hide() {
      visible = false;
      schedule();
    },
    refresh() {
      renderPast();
    },
  };
  GF.startMeetingPolling = schedule;
})();
