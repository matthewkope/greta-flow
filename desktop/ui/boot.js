// Apply the build flags first (features that are off stay hidden), then give
// any section whose panel script isn't present a plain notice instead of an
// empty page. Then start on HOME, keep the recording badge current, and fill
// the status line.
(async () => {
  await GF.loadFeatures();
  for (const tab of document.querySelectorAll(".tab")) {
    const name = tab.dataset.view;
    if (GF.views[name]) continue;
    const slot = document.querySelector(`#view-${name} [data-fallback]`);
    if (slot) {
      GF.views[name] = {
        show: () => GF.unavailable(slot, "This section isn't available in this version yet."),
      };
    }
  }
  // The tray opens the window on a section via #name, or with a "show-view"
  // event when the window is already open.
  GF.refresh();
  GF.show(location.hash.slice(1) || "home");
  listen("show-view", (event) => GF.show(String(event.payload)));
  if (GF.features.meeting_notes) GF.startMeetingPolling();
})();
