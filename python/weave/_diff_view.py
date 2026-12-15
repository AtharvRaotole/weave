"""Portable, self-contained view. No user data is interpreted as markup or code."""
from __future__ import annotations

import json


def _display(value):
    # Preserve Python's exact numeric spelling, including integers beyond 2**53.
    return json.dumps(value, sort_keys=True, allow_nan=False, ensure_ascii=True)


def _call(call):
    return {
        "tool": call["tool"],
        "args": [[k, _display(v)] for k, v in sorted(call["args"].items())],
    }


def render(report):
    view = {
        "changed": report["changed"],
        "cases": [
            {
                "facts": {k: _display(v) for k, v in row["facts"].items()},
                "rule": row["rule"],
                "slot": row["change"]["slot"] if row["change"] is not None else None,
                "before": [_call(c) for c in row["before"]],
                "after": [_call(c) for c in row["after"]],
            }
            for row in report["cases"]
        ],
        "rules": [
            {
                "keys": list(rule["when"]),
                "members": rule["members"],
                "pairs": [[k, a, b] for k, (a, b) in rule["witnesses"].items()],
            }
            for rule in report["rules"]
        ],
    }
    # A JSON script element still terminates at a literal closing script tag.
    payload = json.dumps(view, ensure_ascii=True).replace("<", r"\u003c")
    block = '<script type="application/json" id="payload">' + payload + "</script>"
    return _HTML.replace("@@PAYLOAD@@", block)


_HTML = r"""<!doctype html>
<html lang="en"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">
<title>Weave · Write comparison</title>
<style>
*{box-sizing:border-box}
:root{--ink:#172f29;--muted:#53685f;--paper:#f6f6f0;--line:#d0d8d0;--green:#c6f5a2;--orange:#b84223;--peach:#ffe3d4}
body{margin:0;background:var(--paper);color:var(--ink);font:16px/1.5 system-ui,sans-serif}
main,header,footer{width:min(1090px,92vw);margin:auto}
header,footer,.row,.controls{display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap}
header{border-bottom:1px solid var(--line);padding:17px 0}
.logo{font-weight:820;letter-spacing:-.05em;font-size:25px}.logo span{font-size:16px;color:var(--muted);font-weight:450;letter-spacing:0}
.tag,.small{font:600 12px/1.5 ui-monospace,monospace;letter-spacing:.05em;text-transform:uppercase}
.tag{background:#e1e8df;border-radius:6px;padding:5px 10px}
.intro{margin:32px 0 26px;display:grid;grid-template-columns:1fr auto;gap:16px;align-items:center}
h1,h2,h3,p{margin:0}h1{font-size:clamp(34px,4.8vw,56px);letter-spacing:-.055em;font-weight:610;line-height:1.1}
h2{font-size:23px;letter-spacing:-.035em;line-height:1.25}h3{font-size:16px;font-weight:620}
p{color:var(--muted);max-width:70ch;margin-top:9px}.num{font:570 40px/1.2 system-ui;letter-spacing:-.05em;text-align:right}
button,select{font:inherit;color:inherit;cursor:pointer;border:1px solid var(--line);border-radius:8px;background:white;padding:8px 13px;max-width:100%}
button:hover,select:hover{border-color:var(--ink)}button:focus-visible,select:focus-visible,summary:focus-visible{outline:3px solid #3185af;outline-offset:3px}
button.primary{background:var(--ink);color:white;border-color:var(--ink)}button:disabled{opacity:.5;cursor:default}
.card{background:#fffefa;border:1px solid var(--line);border-radius:18px;padding:22px;margin:16px 0;overflow-wrap:anywhere}
.grid{display:grid;grid-template-columns:minmax(0,1.25fr) minmax(0,1fr);gap:21px}
#why{background:var(--ink);color:white;border-radius:13px;padding:21px;min-width:0}
#why p{color:#c6d8cf;font-size:14px}#why h2{margin:8px 0 15px;letter-spacing:-.025em}
#why .small{color:var(--green)}#why button{border:1px solid #54756a;background:#2a463d;color:white;text-align:left;width:100%;margin:8px 0 0;font-size:14px}
#why button:hover{border-color:var(--green)}
#facts{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:12px;margin:17px 0}
label{display:block;color:var(--muted);font-size:13px}select{display:block;width:100%;margin-top:4px;font:15px/1.4 ui-monospace,monospace;color:var(--ink)}
label.key{font-weight:620;color:var(--ink)}label.key select{background:#e7f8db;border-color:#8abb82}
#status{font-size:14px;color:var(--muted)}.tip{font-size:14px}.calls{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:16px;margin-top:16px}
.call{background:#f5f7f1;border-radius:12px;padding:16px;min-width:0}
.call+.call{background:#f2f4ee}.calls.changed .call+.call{background:#fff5ed}
code{display:block;font:550 15px/1.55 ui-monospace,monospace;white-space:pre-wrap;overflow-wrap:anywhere;margin:9px 0 0}
.arg{font:14px/1.65 ui-monospace,monospace;padding:3px 8px;border-radius:5px;margin:3px 0}
.arg.focus{background:#d8f0c7}.call+.call .arg.focus{background:var(--peach);color:#8d301b;font-weight:660}
.matrix{display:grid;grid-template-columns:repeat(auto-fill,minmax(40px,1fr));gap:6px;margin:16px 0}
.matrix button{border-radius:6px;background:#e7eee6;border:1px solid transparent;font:600 13px ui-monospace,monospace;padding:10px 0}
.matrix button.changed{background:var(--peach);color:#8d301b}
.matrix button[aria-pressed=true]{outline:2px solid var(--ink);outline-offset:1px}.matrix button:hover{border-color:var(--ink)}
.legend{display:flex;align-items:center;gap:6px;font-size:13px}.dot{background:#e7eee6;width:13px;height:13px;display:inline-block;border-radius:3px}.dot.orange{background:#ffc4a8}
footer{padding-bottom:28px;font-size:13px;color:var(--muted)}summary{cursor:pointer}
[hidden]{display:none!important}
@media(max-width:720px){.grid,.calls,.intro{grid-template-columns:1fr}.intro{margin:23px 0 18px}.num{text-align:left;font-size:28px}.card{padding:15px}#why{padding:16px}.logo{font-size:22px}.logo span{font-size:14px}.tag{font-size:10px}.grid{gap:16px}.arg{font-size:13px}.tip{font-size:13px}#facts{gap:9px}select{font-size:13px;padding:8px 5px}}
@media print{.controls,.matrix,button,footer{display:none}#why,#why p,#why .small{background:white;color:black}.card{break-inside:avoid}}
</style></head>
<body>
<header><div class="logo">weave <span> / Write comparison</span></div><div class="tag" id="badge">Local report · Private values</div></header>
<main>
<section class="intro"><div><h1 id="heading">Which writes changed?</h1><p id="intro">Explore the first differing action in each case. No tools run in this report.</p></div>
<div><div class="num" id="count"></div><div class="small">Cases with changed writes</div></div></section>
<div class="card"><div class="grid"><section><div class="row"><h2 id="case"></h2><button id="first" type="button">First change</button></div>
<p id="status" aria-live="polite"></p><div id="facts"></div><p class="tip">Change an input to inspect a different case in this grid.</p></section>
<aside id="why"><div class="small" id="scope"></div><h2 id="reason"></h2><p id="support"></p><div id="witness"></div></aside></div>
<section id="pair" class="card row" hidden><span id="pairlabel"></span><button id="swap" type="button"></button></section>
<div id="writes" aria-live="polite"></div></div>
<div class="card"><div class="row"><h2>All cases</h2><div class="legend"><span class="dot orange"></span> Changed &nbsp; <span class="dot"></span> Same</div></div>
<div id="matrix" class="matrix"></div><div class="controls"><button id="back" type="button" disabled>Back one case</button><button id="fix" class="primary" type="button" hidden>Restore the visibility check</button></div></div>
<details class="card"><summary>What does the explanation guarantee?</summary><p>A condition fixes the fewest fields that keep the same first difference across every matching case in this grid. Equal arguments may still vary. Each comparison button shows two recorded cases that differ in just the named field. A different first difference can still be a problem.</p><p>The scope ends at the listed inputs. Matching proposals cannot establish backend behavior or user consent.</p></details>
</main><footer><span id="foot">This file includes private inputs and proposed arguments.</span><span>Weave · Offline inspection</span></footer>
<noscript>Enable JavaScript to inspect this local report.</noscript>
@@PAYLOAD@@
<script>
"use strict";
const $=id=>document.getElementById(id);
const make=(kind,text,cls)=>{const node=document.createElement(kind);node.textContent=text;if(cls)node.className=cls;return node};
let data, current, previous;
function drawCall(side,call,other,different){
  const box=make("div","","call");
  box.append(make("div",side,"small"));
  if(!call){box.append(make("code","No write"));return box}
  box.append(make("code",call.tool+"(…)"));
  const otherArgs=new Map(other?other.args:[]);
  for(const [key,value] of call.args){
    const changed=different&&(!other||other.tool!==call.tool||otherArgs.get(key)!==value);
    box.append(make("div",key+" = "+value,"arg"+(changed?" focus":"")));
  }
  return box;
}
function display(index,remember=true){
  $("pair").hidden=true;
  if(remember&&current!==index)previous=current;
  current=index;
  const row=data.cases[index],rule=row.rule===null?null:data.rules[row.rule];
  $("case").textContent="Case "+(index+1);
  $("status").textContent=rule?"The first difference is write "+(row.slot+1)+".":"The proposed writes match.";
  $("back").disabled=previous===null;
  $("first").disabled=!data.changed;
  $("facts").replaceChildren();
  for(const [name,value] of Object.entries(row.facts)){
    const label=make("label",name,rule&&rule.keys.includes(name)?"key":"");
    const select=document.createElement("select");
    for(const v of new Set(data.cases.map(c=>c.facts[name]))){
      select.add(new Option(v,v,false,v===value));
    }
    select.onchange=()=>{
      const match=data.cases.findIndex(c=>Object.keys(row.facts).every(k=>c.facts[k]===(k===name?select.value:row.facts[k])));
      if(match>=0)display(match);
    };
    label.append(select);$("facts").append(label);
  }
  $("scope").textContent=rule?"Smallest condition for this case":"No changed write";
  $("reason").textContent=rule?(rule.keys.map(k=>k+" = "+row.facts[k]).join(" and ")||"Every input combination"):"Both versions agree here.";
  $("support").textContent=rule?"The same first difference appears in all "+rule.members.length+" matching cases.":"Agreement covers only the ordered writes for this input.";
  $("witness").replaceChildren();
  if(rule)for(const [key,a,b] of rule.pairs){
    const btn=make("button","Vary only "+key+" · "+(a+1)+" ↔ "+(b+1));
    btn.type="button";btn.onclick=()=>contrast(key,a,b,b);
    $("witness").append(btn);
  }
  const writes=$("writes");writes.replaceChildren();
  const n=Math.max(row.before.length,row.after.length);
  if(n===0)writes.append(make("p","Neither version proposes a write."));
  for(let i=0;i<n;i++){
    const a=row.before[i],b=row.after[i];
    const different=JSON.stringify(a)!==JSON.stringify(b);
    const block=make("div","","calls"+(different?" changed":""));
    block.append(drawCall("Before · "+(i+1),a,b,different),drawCall("After · "+(i+1),b,a,different));writes.append(block);
  }
  [...$("matrix").children].forEach((btn,i)=>btn.setAttribute("aria-pressed",String(i===index)));
}
function contrast(key,a,b,selected){
  display(selected);
  const other=selected===a?b:a;
  $("pairlabel").textContent="Only "+key+" changes between cases "+(a+1)+" and "+(b+1)+".";
  $("swap").textContent="Show case "+(other+1);
  $("swap").onclick=()=>contrast(key,a,b,other);
  $("pair").hidden=false;
}
function load(report){
  data=report;current=null;previous=null;
  $("count").textContent=data.changed+" / "+data.cases.length;
  $("matrix").replaceChildren();
  data.cases.forEach((row,i)=>{
    const changed=row.rule!==null;
    const button=make("button",i+1,changed?"changed":"");
    button.type="button";button.setAttribute("aria-label","Case "+(i+1)+(changed?", changed":", same"));
    button.onclick=()=>display(i);$("matrix").append(button);
  });
  display(Math.max(0,data.cases.findIndex(row=>row.rule!==null)),false);
}
$("first").onclick=()=>display(data.cases.findIndex(row=>row.rule!==null));
$("back").onclick=()=>{if(previous!==null)display(previous)};
load(JSON.parse($("payload").textContent));
</script>
</body></html>
"""
