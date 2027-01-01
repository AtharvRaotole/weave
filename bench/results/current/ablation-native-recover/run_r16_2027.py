#!/usr/bin/env python3
import json, os, subprocess, sys, glob
from pathlib import Path
A = Path("/workspace/bench-current/ablation_native_recover")
CAP = 2.60
env = dict(os.environ, WEAVE_BENCH_LIVE="1", WEAVE_BENCH_NET="1", PYTHONPATH=str(A/"src"))
head = subprocess.check_output(["git","rev-parse","HEAD"],cwd=A/"src",text=True).strip()
assert head == "5ab417e273f416077200ffcd546ad61421cb4252"
assert not subprocess.check_output(["git","status","--porcelain","--untracked-files=no"],cwd=A/"src",text=True).strip()

def spent():
    total=0.0
    for d in glob.glob(str(A/"r16/*rep1-2027")):
        p=Path(d)/"rows.jsonl"
        if p.exists():
            total += sum(json.loads(l)["usd"] for l in p.read_text().splitlines() if l.strip())
    return total

cats=[("lc","multi_turn_long_context","lc39r16",0.62927445,39),
      ("mp","multi_turn_miss_param","mp57r16",0.4679223,57),
      ("mf","multi_turn_miss_func","mf67r16",0.694935,67)]
for c,cat,tasks,prev,n in cats:
    s=spent()
    remaining=CAP-s
    later=sum(x[3] for x in cats[cats.index((c,cat,tasks,prev,n))+1:])
    if remaining < prev*1.15:
        print(f"SKIP {c}: remaining {remaining:.4f}",flush=True)
        continue
    assert not glob.glob(str(A/f"r16/*r16-{c}-rep1-2027"))
    # Keep enough reserve for later categories while giving this one ample room.
    budget=min(remaining-0.10, max(prev*1.35, remaining-later*0.9))
    budget=round(min(budget, remaining-0.10),4)
    cmd=["/workspace/bench-current/venv/bin/python","-m","bench.bfcl.run","--allow-live",
         "--model","gpt-5.4-mini-2026-03-17","--effort","none",
         "--base-url","https://atharvraotole-4504-resource.services.ai.azure.com/openai/v1",
         "--api-key-env","AZURE_OPENAI_API_KEY","--deployment","gpt-5.4-mini",
         "--arms","native","--repeats","1","--workers","4","--reserve-usd","0.05","--cache-key",
         "--native-recover-v3","--capture-requests","--category",cat,"--tasks","@"+tasks,"--seed","2027",
         "--usd-budget",str(budget),"--out",str(A/"r16"),f"--tag=-abl-native-recover-r16-{c}-rep1-2027"]
    print(f"START {c} spent={s:.4f} budget={budget}",flush=True)
    with open(A/f"r16{c}-2027.log","w") as log:
        rc=subprocess.run(cmd,cwd=A/"src",env=env,stdout=log,stderr=subprocess.STDOUT).returncode
    print(f"END {c} rc={rc} spent={spent():.4f}",flush=True)
    if rc:
        sys.exit(rc)
print("DONE",flush=True)
