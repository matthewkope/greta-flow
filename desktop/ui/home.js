// HOME: voice stats drawn as a status screen, plus today's dictations.
(() => {
  const { el } = GF;

  function stat(key, value, unit) {
    return el("div", { class: "stat" },
      el("span", { class: "k", text: key }),
      el("span", { class: "v" }, value, unit ? el("small", { text: unit }) : null));
  }

  function level(words, max) {
    if (!words) return "";
    if (words <= max / 3) return " l1";
    if (words <= (2 * max) / 3) return " l2";
    return " l3";
  }

  // One column per week, rows Sunday→Saturday, oldest week on the left.
  function tiles(days) {
    const byDay = new Map(days.map((d) => [d.day, d]));
    const max = Math.max(1, ...days.map((d) => d.words || 0));
    const today = new Date();
    today.setHours(12, 0, 0, 0);
    const start = new Date(today);
    start.setDate(start.getDate() - (days.length ? days.length - 1 : 29));
    start.setDate(start.getDate() - start.getDay()); // back to Sunday
    const grid = el("div", { class: "tiles", role: "img", "aria-label": "Daily dictation over the last 30 days" });
    for (const d = new Date(start); d <= today; d.setDate(d.getDate() + 1)) {
      const key = GF.dayKey(d.getTime());
      const info = byDay.get(key);
      const words = info ? info.words : 0;
      const label = d.toLocaleDateString(undefined, { weekday: "short", month: "short", day: "numeric" });
      grid.append(el("span", {
        class: "tile" + level(words, max) + (key === GF.dayKey(Date.now()) ? " today" : ""),
        title: `${label}: ${GF.num(words)} words, ${info ? info.entries : 0} entries`,
      }));
    }
    return grid;
  }

  function legend() {
    return el("div", { class: "legend" }, "less",
      el("span", { class: "tile" }), el("span", { class: "tile l1" }),
      el("span", { class: "tile l2" }), el("span", { class: "tile l3" }), "more");
  }

  async function renderStats() {
    const box = document.getElementById("stats");
    let s;
    try {
      s = await GF.call("history_stats", { tzOffsetMin: GF.tzOffsetMin() });
    } catch (err) {
      if (GF.isMissing(err)) {
        return GF.unavailable(box, "Voice stats aren't available in this version yet.");
      }
      return GF.unavailable(box, `Couldn't load stats: ${err}`);
    }
    const days = (n) => (n === 1 ? "day" : "days");
    box.replaceChildren(
      el("div", { class: "statgrid" },
        stat("STREAK", GF.num(s.current_streak_days), days(s.current_streak_days)),
        stat("BEST", GF.num(s.best_streak_days), days(s.best_streak_days)),
        stat("WORDS", GF.num(s.total_words)),
        stat("WPM", s.wpm === null || s.wpm === undefined ? "—" : Math.round(s.wpm),
          s.wpm_entries ? `from ${GF.num(s.wpm_entries)}` : "no timed dictations")),
      el("h2", { text: "LAST 30 DAYS" }),
      tiles((s.recent_days || []).map((d) => ({ day: d.date, words: d.words, entries: d.entries }))),
      legend(),
      el("dl", { class: "defs" },
        el("div", {}, el("dt", { text: "WPM: " }),
          el("dd", { text: "words ÷ minutes of recorded dictation audio (pauses included). Meetings and older entries without timing don't count." })),
        el("div", {}, el("dt", { text: "Streak: " }),
          el("dd", { text: "days in a row with at least one dictation or meeting, ending today, or yesterday if you haven't dictated yet today." }))),
    );
  }

  async function renderToday() {
    const box = document.getElementById("home-today");
    let page;
    try {
      const midnight = new Date();
      midnight.setHours(0, 0, 0, 0);
      page = await GF.call("history_query", { query: { offset: 0, limit: 5, from_ms: midnight.getTime() } });
    } catch (err) {
      if (GF.isMissing(err)) return GF.unavailable(box, "Dictation history isn't available in this version yet. Recent dictations are in the menu-bar menu.");
      return GF.unavailable(box, `Couldn't load history: ${err}`);
    }
    const items = page.entries;
    if (!items.length) {
      box.replaceChildren(el("div", { class: "empty", text: "Nothing yet today. Hold your shortcut and speak." }));
      return;
    }
    box.replaceChildren(...items.map((e) => GF.renderEntry(e, renderToday)));
    if (page.total > items.length) {
      box.append(el("button", { class: "link", text: "See all history ▸", onclick: () => GF.show("history") }));
    }
  }

  GF.views.home = {
    show() {
      renderStats();
      renderToday();
    },
    refresh() {
      renderStats();
      renderToday();
    },
  };
})();
