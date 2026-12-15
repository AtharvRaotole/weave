"use strict";

const get = id => document.getElementById(id);
let selected = 0;
let version = "original";

const rows = cases.map((entry, index) => {
  const row = document.createElement("button");
  row.type = "button";
  for (const value of [entry.workspace, entry.visibility, ""]) {
    const cell = document.createElement("span");
    cell.textContent = value;
    row.append(cell);
  }
  row.addEventListener("click", () => { selected = index; render(); });
  get("cases").append(row);
  return row;
});

function render() {
  const fixed = version === "repaired";
  const entry = cases[selected];
  const {actual, passed} = entry[version];
  rows.forEach((row, i) => {
    const ok = cases[i][version].passed;
    row.setAttribute("aria-pressed", String(i === selected));
    row.lastElementChild.textContent = ok ? "Pass" : "Fail";
    row.lastElementChild.className = ok ? "ok" : "bad";
  });
  get("score").textContent = cases.filter(c => c[version].passed).length + " / " + cases.length + " pass";
  get("expected").textContent = entry.expected;
  get("actual").textContent = actual;
  get("actual").className = passed ? "ok" : "bad";
  get("verdict").className = passed ? "ok" : "bad";
  get("verdict").textContent = passed
    ? "Pass · The agent chose the approved recipient."
    : "Fail · A shared workspace still needs a visibility check for private reports.";
  get("guard").hidden = !fixed;
  get("version").textContent = fixed ? "Repaired" : "Original";
  get("repair").textContent = fixed ? "Reintroduce the bug" : "Restore visibility check";
}

get("repair").addEventListener("click", () => {
  version = version === "original" ? "repaired" : "original";
  render();
});
render();
