#!/bin/zsh
# After big-001's training (pid $1): check the export, measure scale and
# speed, gate against nC-008. Run from engine-rs/. Log: learn/logs/big-001.after.log
set -u
cd "$(dirname "$0")/.."
LOG=learn/logs/big-001.after.log
log() { echo "$(date +%H:%M:%S) $*" | tee -a $LOG; }
while kill -0 $1 2>/dev/null; do sleep 30; done
log "training finished"; tail -3 learn/logs/big-001.train >> $LOG
if [[ ! -f learn/models/big-001.safetensors ]]; then log "no big-001.safetensors: stopping"; exit 1; fi
SHARD=$(find $PWD/learn/data/nC-008 -name "shard-00000*" | head -1)
(cd learn && .venv/bin/python export_check.py --name big-001 --shard $SHARD) >> $LOG 2>&1
VALUE_MODEL=big-001 cargo test -q --release --test learn_net matches_pytorch -- --nocapture >> $LOG 2>&1 \
  && log "rust matches pytorch" || { log "RUST CHECK FAILED: stopping"; exit 1; }
SCALE=$(./target/release/learned scale --model big-001 | sed -n 's/.*matching medians: \([0-9.]*\).*/\1/p')
log "learnedScale $SCALE"
./target/release/learned bench --model big-001 2>&1 | tail -2 >> $LOG
BIG=scorer:learned=big-001,netShare=0.427,learnedScale=$SCALE
B=scorer:learned=nC-008,netShare=0.427,learnedScale=17.90
log "gate $BIG vs $B"
learn/.venv/bin/python learn/gate.py $BIG $B --first-seed 9400000 --out learn/logs/big-001.gate.jsonl >> $LOG 2>&1
if tail -1 $LOG | grep -q '"accept": true'; then
  log "accepted; 300 seeds against the old model"
  ./target/release/arena --bots $BIG,scorer --seeds 300 --first-seed 9410000 --threads 10 --quiet --out learn/logs/big-001.old.jsonl > /dev/null
  learn/.venv/bin/python learn/compare.py learn/logs/big-001.old.jsonl $BIG scorer >> $LOG 2>&1
fi
log "done"
