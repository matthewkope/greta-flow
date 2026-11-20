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

  GF.views.meetings = {
    show() {
      if (!panel) panel = window.GretaMeetingPanel.mount(document.getElementById("meeting-root"));
      schedule();
      poll();
    },
    hide() {
      if (panel) panel.unmount();
      panel = null;
      schedule();
    },
    refresh() {
      if (panel) panel.refresh();
    },
  };
  GF.startMeetingPolling = schedule;
})();
