#!/usr/bin/env bash
# Runs the extractor over a sample of the archive, downloading only its submissions. The output
# goes to output/sample-PERCENT.
#
# Usage: scripts/extract-sample.sh PERCENT [EXTRACTOR ARGS...]
#   TRACE_REMOTE  the rclone remote and bucket (default ovhcloud-uk:intake-archive-bucket)
set -euo pipefail
if [[ $# -lt 1 ]]; then
  echo "Usage: $0 PERCENT [EXTRACTOR ARGS...]" >&2
  exit 1
fi
percent="$1"
shift
source "$(dirname "$0")/extract-common.sh"

reject_other_samples "$@"
confirm_scope "$percent"
run_observing "$percent" --remote "${TRACE_REMOTE:-ovhcloud-uk:intake-archive-bucket}" --sample "$percent" "$@"
