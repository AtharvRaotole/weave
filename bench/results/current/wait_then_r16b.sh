#!/bin/bash
while ! grep -q '^ALL DONE' /workspace/bench-current/run.log; do sleep 30; done
bash /workspace/bench-current/run_r16b.sh
