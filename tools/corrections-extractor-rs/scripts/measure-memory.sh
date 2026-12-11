#!/usr/bin/env bash
# Runs a command and records how much memory it holds while it runs, next to what it was doing:
# how the relations absence signal was found to hold 18.7 GiB on the archive of December 1, 2026.
#
# Usage: [WATCH=DIR] scripts/measure-memory.sh OUTDIR -- COMMAND...
#
# Writes into OUTDIR:
#   run.log    the command's output (stdout and stderr)
#   time.txt   /usr/bin/time -v: elapsed, CPU, peak resident memory
#   rss.tsv    every 2 s: seconds, resident MiB, swapped MiB, WATCH's size in MiB (spill files),
#              and the last line of run.log, so a peak can be put down to the step that ran
# and prints one summary line. A step's peak, for a relations run:
#   awk -F'\t' 'NR>1 && $2>peak[$5] {peak[$5]=$2} END {for (s in peak) print peak[s], s}' OUTDIR/rss.tsv
#
# The resident size is the process's own (the program under taskset and nice is the same process).
set -u
out="$1"
[ "${2:-}" = "--" ] || { echo "usage: [WATCH=DIR] $0 OUTDIR -- COMMAND..." >&2; exit 2; }
shift 2
mkdir -p "$out"
log="$out/run.log"
/usr/bin/time -v -o "$out/time.txt" "$@" > "$log" 2>&1 &
timer=$!
pid=""
for _ in $(seq 1 50); do
  pid="$(pgrep -P $timer | head -1)"
  [ -n "$pid" ] && break
  sleep 0.1
done
start=$(date +%s)
printf "seconds\trss_mib\tswap_mib\twatch_mib\tlast_line\n" > "$out/rss.tsv"
while kill -0 "$timer" 2>/dev/null; do
  if [ -n "$pid" ] && [ -r "/proc/$pid/status" ]; then
    rss=$(awk '/^VmRSS/ {print int($2/1024)}' "/proc/$pid/status" 2>/dev/null)
    swap=$(awk '/^VmSwap/ {print int($2/1024)}' "/proc/$pid/status" 2>/dev/null)
    last=$(tail -c 300 "$log" 2>/dev/null | tr '\r' '\n' | grep -v '^$' | tail -1 | cut -c1-120)
    watch=0
    [ -n "${WATCH:-}" ] && [ -d "$WATCH" ] && watch=$(( $(du -sb "$WATCH" 2>/dev/null | cut -f1) / 1048576 ))
    printf "%s\t%s\t%s\t%s\t%s\n" $(( $(date +%s) - start )) "${rss:-0}" "${swap:-0}" "$watch" "$last" >> "$out/rss.tsv"
  fi
  sleep 2
done
wait $timer
status=$?
peak=$(awk -F': ' '/Maximum resident/ {printf "%.2f", $2/1048576}' "$out/time.txt")
elapsed=$(awk -F': ' '/Elapsed/ {print $2}' "$out/time.txt")
maxswap=$(awk -F"\t" 'NR>1 && $3>m {m=$3} END {print m+0}' "$out/rss.tsv")
echo "$(basename "$out")	exit=$status	peak_rss_gib=$peak	max_swap_mib=$maxswap	elapsed=$elapsed"
exit "$status"
