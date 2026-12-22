// MODELS: speech-recognition models (Parakeet + user files) and the separate
// summary model setting.
(() => {
  const { el } = GF;
  const msg = () => document.getElementById("model-msg");
  const SOURCE_TAG = { "built-in": "BUILT-IN", download: "DOWNLOADED", file: "YOUR FILE" };

  function row(r) {
    const usable = r.installed && !r.problem;
    const item = el("div", {
      class: "item" + (usable && !r.active ? "" : " static"),
      title: r.path || "",
      onclick: usable && !r.active ? () => select(r.id) : null,
    },
      el("span", { class: "bullet", text: r.active ? "▸" : "•" }),
      el("span", { class: "label" },
        r.label,
        el("br"),
        el("span", { class: "tag", text: SOURCE_TAG[r.source] || r.source }),
        r.path ? el("span", { class: "small", text: `  ${r.path}` }) : null,
        r.problem ? el("div", { class: "problem", text: r.problem }) : null),
      r.active ? el("span", { class: "note", text: "in use" }) : null,
      r.source === "file" && !r.active
        ? el("span", {
            class: "note", text: "remove",
            onclick: async (ev) => {
              ev.stopPropagation();
              try {
                await GF.call("models_remove", { path: r.id });
                GF.say(msg(), `Removed ${r.label}. The file itself is untouched.`);
                render();
              } catch (err) {
                GF.say(msg(), String(err), true);
              }
            },
          })
        : null);
    return item;
  }

  async function select(id) {
    try {
      await GF.call("models_select", { id });
      GF.say(msg(), "Switching… the menu-bar icon shows progress while it loads.");
    } catch (err) {
      GF.say(msg(), String(err), true);
    }
  }

  async function render() {
    let s;
    try {
      s = await GF.call("models_state");
    } catch (err) {
      return GF.unavailable(document.getElementById("model-rows"), `Couldn't load models: ${err}`);
    }
    document.getElementById("model-rows").replaceChildren(...s.rows.map(row));
    document.getElementById("model-cycle").disabled = !s.can_cycle;
    // No summary model while meeting notes are off in this build.
    const sum = s.summary;
    if (!sum) return;
    const ok = sum.state === "ready" || sum.state === "loading";
    document.getElementById("summary-status").replaceChildren(
      el("div", { class: "item static" },
        el("span", { class: "bullet", text: ok ? "▸" : "×" }),
        el("span", { class: "label" }, sum.path || "No summary model set",
          el("div", { class: ok || sum.state === "none" ? "small" : "problem", text: sum.detail })),
        el("span", { class: "note", text: sum.state.toUpperCase() })));
  }

  let downloadTimer = null;
  async function downloadProgress() {
    const d = await GF.call("summary_model_download_state");
    const button = document.getElementById("summary-download");
    button.disabled = d.active;
    if (d.active) {
      const pct = d.total ? Math.floor((d.bytes / d.total) * 100) : 0;
      GF.say(smsg(), `Downloading… ${pct}%`);
    } else {
      clearInterval(downloadTimer);
      downloadTimer = null;
    }
  }

  document.getElementById("model-cycle").onclick = async () => {
    try {
      const label = await GF.call("models_cycle");
      GF.say(msg(), `Switching to ${label}…`);
    } catch (err) {
      GF.say(msg(), String(err), true);
    }
  };
  document.getElementById("model-pick").onclick = async () => {
    try {
      const path = await GF.call("models_pick_file");
      if (path) GF.say(msg(), `Added and switching to ${path}`);
      render();
    } catch (err) {
      GF.say(msg(), String(err), true);
    }
  };
  document.getElementById("model-add").onclick = async () => {
    const input = document.getElementById("model-path");
    try {
      const path = await GF.call("models_add_path", { path: input.value, label: null });
      input.value = "";
      GF.say(msg(), `Added ${path}. Click it to switch.`);
      render();
    } catch (err) {
      GF.say(msg(), String(err), true);
    }
  };
  document.getElementById("model-browse").onclick = () => GF.call("open_models_page");

  const smsg = () => document.getElementById("summary-msg");
  document.getElementById("summary-save").onclick = async () => {
    const input = document.getElementById("summary-path");
    try {
      await GF.call("summary_model_set_path", { path: input.value });
      input.value = "";
      GF.say(smsg(), "Saved.");
      render();
    } catch (err) {
      GF.say(smsg(), String(err), true);
    }
  };
  document.getElementById("summary-pick").onclick = async () => {
    try {
      const info = await GF.call("summary_model_pick_folder");
      if (info) GF.say(smsg(), `Saved ${info.path}.`);
      render();
    } catch (err) {
      GF.say(smsg(), String(err), true);
    }
  };
  document.getElementById("summary-download").onclick = async () => {
    clearInterval(downloadTimer);
    downloadTimer = setInterval(downloadProgress, 500);
    try {
      await GF.call("summary_model_download");
      GF.say(smsg(), "Downloaded and verified.");
    } catch (err) {
      GF.say(smsg(), String(err), true);
    } finally {
      await downloadProgress();
      render();
    }
  };
  document.getElementById("summary-clear").onclick = async () => {
    await GF.call("summary_model_clear");
    GF.say(smsg(), "Cleared.");
    render();
  };

  GF.views.models = { show: render, refresh: render };
})();
