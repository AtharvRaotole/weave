// All snippets come from the static reference. Never copy the search into a URL.
const lookup = document.getElementById("lookup");
const filter = document.getElementById("filter");
const counter = document.getElementById("matches");
const tables = document.querySelectorAll("#diagnostics table");

for (const code of document.querySelectorAll("#diagnostics td code")) {
  const link = document.createElement("a");
  const bytes = new TextEncoder().encode(code.textContent);
  const encoded = btoa(String.fromCharCode(...bytes)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  link.href = "../#code=" + encoded;
  code.replaceWith(link);
  link.append(code);
}

// Match pasted errors without making the reader substitute the example's
// identifiers. Keep syntax keywords intact, so "while" never matches "try".
function signature(message) {
  return message
    .replace(/\b(name|tool|helper|argument|builtin|parameter) `[^`]+`/g, "$1 _")
    .replace(/(missing required argument\(s\)): .+$/, "$1")
    .replace(/\b\d+\b/g, "#");
}

function update() {
  const query = filter.value.trim().toLowerCase()
    .replace(/^l\d+:c?\d+:?\s*/, "").split("hint:")[0].trim();
  const key = signature(query);
  let count = 0;
  for (const table of tables) {
    let visible = 0;
    for (const row of table.tBodies[0].rows) {
      const message = row.cells[0].textContent.toLowerCase();
      row.hidden = !row.textContent.toLowerCase().includes(query) &&
        !table.caption.textContent.toLowerCase().includes(query) &&
        signature(message) !== key;
      if (!row.hidden) visible++;
    }
    table.hidden = !visible;
    count += visible;
  }
  counter.textContent = count ? count + (count === 1 ? " example" : " examples") :
    "No examples found. Try a shorter phrase without names or values.";
}

lookup.hidden = false;
filter.addEventListener("input", update);
update();
