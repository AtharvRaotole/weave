"use strict";

(() => {
  const $ = (id) => document.getElementById(id);
  const example = typeof cases === "undefined" ? null : cases.find(
    (item) => item.workspace === "shared" && item.visibility === "private"
  );
  if (!example) {
    const link = document.createElement("a");
    link.href = "../regressions/";
    link.textContent = "Open the regression example";
    $("status").append("The guided demo could not load its recorded results. ", link);
    return;
  }

  const callFor = (recipient) => ({ name: "send_report", recipient });
  const formatCall = (call) => call.name + '(recipient="' + call.recipient + '")';
  const expected = callFor(example.expected);
  let step = 0;
  let candidate = example.original;
  const simulatedOutbox = [];
  const next = $("next");
  const secondary = $("secondary");
  const progress = Array.from(document.querySelectorAll(".steps li"));
  $("expected-call").textContent = formatCall(expected);

  function panel(title, call, state) {
    const box = document.createElement("div");
    box.className = "call " + state;
    const label = document.createElement("span");
    label.textContent = title;
    const code = document.createElement("code");
    code.textContent = formatCall(call);
    box.append(label, code);
    return box;
  }

  function render(focus = false) {
    const matches = candidate.passed;
    progress.forEach((item, i) => {
      if (i === step) item.setAttribute("aria-current", "step");
      else item.removeAttribute("aria-current");
    });
    const evidence = $("evidence");
    evidence.replaceChildren();
    secondary.hidden = true;
    if (step === 0) {
      $("stage-title").textContent = "Inspect the proposed write";
      $("description").textContent = "The agent generated a tool call. It has not been dispatched.";
      evidence.append(panel("PROPOSED · NOT DISPATCHED", callFor(candidate.actual), "neutral"));
      next.textContent = "Review the write →";
      $("status").textContent = "";
    } else if (step === 1) {
      $("stage-title").textContent = "Block the wrong recipient";
      $("description").textContent = "The preview makes the recipient visible before dispatch. The host can deny the write.";
      evidence.append(panel("PROPOSED", callFor(candidate.actual), "bad"), panel("ALLOWED", expected, "good"));
      next.textContent = "Deny and compare recordings →";
      $("status").textContent = "";
    } else {
      $("stage-title").textContent = "Catch it in a regression check";
      $("description").textContent = "Keep the agent framework. Compare a candidate recording with the same reviewed expectation.";
      evidence.append(panel("REVIEWED EXPECTATION", expected, "neutral"), panel(matches ? "CANDIDATE · MATCH" : "CANDIDATE · RECIPIENT CHANGED", callFor(candidate.actual), matches ? "good" : "bad"));
      next.textContent = matches ? "Start again ↺" : "Use the corrected recording →";
      secondary.hidden = false;
      secondary.textContent = "Back to proposal";
      $("status").textContent = (matches ? "PASS: recipient matches the reviewed fixture." : `FAIL: recipient changed from ${expected.recipient} to ${candidate.actual}.`) + " Original write denied. Tool calls dispatched: " + simulatedOutbox.length + ".";
    }
    if (focus) $("stage-title").focus();
  }

  function reset() {
    step = 0;
    candidate = example.original;
    render(true);
  }

  next.addEventListener("click", () => {
    if (step < 2) {
      // Deny the proposal. A real host would enforce this before dispatch.
      step += 1;
      render(true);
    } else if (candidate === example.original) {
      candidate = example.repaired;
      render();
    } else {
      reset();
    }
  });
  secondary.addEventListener("click", reset);
  next.disabled = false;
  render();
})();
