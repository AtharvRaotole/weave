#!/bin/bash
while ! grep -q '^ALL DONE' /workspace/bench-1.5.2/run.log; do sleep 30; done
bash /workspace/bench-1.5.2/run_r16b.sh
