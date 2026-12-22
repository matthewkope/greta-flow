"use strict";
const counts = new Map();
const logEvent = line => {
  const log = document.querySelector("#events");
  log.textContent += line + "\n";
};
if (window === parent) {
  window.addEventListener("message", e => {
    if (e.origin === "http://127.0.0.1:FRAME_PORT" &&
        e.source === document.querySelector("iframe").contentWindow &&
        typeof e.data === "string") logEvent(e.data);
  });
}
for (const type of ["keydown", "paste", "beforeinput", "input"]) {
  document.addEventListener(type, e => {
    if (type === "keydown" && e.key !== "Enter") return;
    const field = e.composedPath()[0];
    const name = (field.id || "outside") + " " + (type === "keydown" ? "Return" : type);
    const count = (counts.get(name) || 0) + 1;
    counts.set(name, count);
    const value = type === "input" ? JSON.stringify(field.value ?? field.textContent) : "";
    const line = [name, "#" + count, e.inputType, value].filter(Boolean).join(" ");
    if (window === parent) logEvent(line);
    else parent.postMessage(line, "http://127.0.0.1:MAIN_PORT");
  }, true);
}
