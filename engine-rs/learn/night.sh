#!/bin/zsh
# Overnight settings experiment (2026-12-15): three loops from gen-029, one
# after another, then each one's best against gen-029 and the old model.
#   A  control       loop2's settings
#   B  more data     4,000 games a generation, 8 generations in the window
#   C  faster wins   late wins discounted (0.85 a round past round 6)
# Run from engine-rs/:  learn/night.sh
set -u
cd "$(dirname "$0")/.."
PY=learn/.venv/bin/python
# Wait for other arena/self-play runs (the trading measurements) to finish.
while ps -Ao command | grep -E "^[^ ]*target/release/(arena|selfplay) " >/dev/null; do sleep 30; done
start=$(date +%s); stop=$(date -j -f "%H:%M" "06:10" +%s); (( stop < start )) && stop=$((stop + 86400))
slot=$(( (stop - start) / 3 ))
t() { date -r $(( start + $1 * slot )) +%H:%M; }
echo "night: start $(date +%H:%M), A until $(t 1), B until $(t 2), C until $(t 3)"
common=(--best gen-029 --share 0.427 --base learn/data/policy-g20)
$PY learn/loop2.py $common --prefix nA --log-name nightA --until $(t 1) --start-gen 1
$PY learn/loop2.py $common --prefix nB --log-name nightB --until $(t 2) --start-gen 1 --games 4000 --window 8
$PY learn/loop2.py $common --prefix nC --log-name nightC --until $(t 3) --start-gen 1 --win-discount 0.85
echo "night: loops done $(date +%H:%M)"
$PY learn/night_final.py
echo "night: finished $(date +%H:%M)"
