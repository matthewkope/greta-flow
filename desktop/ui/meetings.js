// MEETINGS tab: mounts the meeting notes panel (meeting.js) and keeps the
// sidebar "● REC" badge in sync with meeting_state().active.
(() => {
  let panel = null;
  let poller = null;

  function badge(active) {
    document.getElementById("rec-badge").hidden = !active;
  }

  async function poll() {
    try {
      badge(!!(await GF.call("meeting_state")).active);
    } catch (_) {
      badge(false);
    }
  }

  function schedule() {
    clearInterval(poller);
    poller = setInterval(poll, panel ? 1000 : 5000);
  }

  // Shown after "Take notes" on a meeting-app notification. Recording only
  // starts from the Start button, through the normal meeting_start.
  async function confirmPrompt() {
    const root = document.getElementById("meeting-prompt");
    let d;
    try {
      d = await GF.call("meeting_detect_state");
    } catch (_) {
      d = {};
    }
    root.hidden = !d.pending;
    if (!d.pending) return;
    const msg = GF.el("div", { class: "msg", role: "status" });
    const close = () => GF.call("meeting_prompt_dismiss").finally(() => { root.hidden = true; });
    const start = GF.el("button", { class: "btn", text: "Start" });
    start.onclick = () =>
      GF.call("meeting_start", { source: "microphone" })
        .then(close)
        .then(() => panel && panel.refresh())
        .catch((e) => { msg.textContent = String(e); });
    const cancel = GF.el("button", { class: "btn", text: "Cancel" });
    cancel.onclick = close;
    root.replaceChildren(
      GF.el("p", { text: `${d.pending} is using your microphone. Record your microphone for notes from this meeting?` }),
      GF.el("div", { class: "row" }, start, cancel),
      msg,
    );
  }

  GF.views.meetings = {
    show() {
      if (!panel) panel = window.GretaMeetingPanel.mount(document.getElementById("meeting-root"));
      schedule();
      poll();
      confirmPrompt();
    },
    hide() {
      if (panel) panel.unmount();
      panel = null;
      schedule();
    },
    refresh() {
      if (panel) panel.refresh();
      confirmPrompt();
    },
  };
  GF.startMeetingPolling = schedule;
})();
