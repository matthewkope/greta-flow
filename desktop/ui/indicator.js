const { invoke } = window.__TAURI__.core;
const button = document.querySelector("button");
const label = document.getElementById("label");
const wave = document.getElementById("wave");
const bars = Array.from({ length: 21 }, () => wave.appendChild(document.createElement("i")));
let current;
let timer;

async function sample(session) {
  const level = await invoke("indicator_level", { id: session.id });
  if (session !== current) return;
  const bar = wave.appendChild(wave.firstElementChild);
  bar.style.height = (2 + 24 * level) + "px";
  timer = setTimeout(() => sample(session), 33);
}

function render(session) {
  clearTimeout(timer);
  current = session;
  const busy = session.phase === "transcribing";
  button.disabled = busy;
  wave.hidden = busy;
  label.textContent = busy ? "Transcribing…" : "Stop";
  button.setAttribute("aria-label", busy ? "Transcribing" : "Stop recording");
  for (const bar of bars) bar.style.height = "2px";
  if (session.phase === "recording") sample(session);
}

button.onmousedown = event => event.preventDefault();
button.onclick = () => {
  if (current?.phase === "recording") invoke("indicator_stop", { id: current.id });
};

window.__TAURI__.webviewWindow.getCurrentWebviewWindow()
  .listen("dictation-phase", event => render(event.payload))
  .then(async () => {
    const initial = await invoke("indicator_state");
    if (!current) render(initial);
  });
