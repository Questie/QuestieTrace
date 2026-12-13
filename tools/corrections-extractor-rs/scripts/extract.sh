#!/usr/bin/env bash
# Runs the extractor over the whole archive, downloading what is new from the bucket.
#
# Usage: scripts/extract.sh [EXTRACTOR ARGS...]
#   TRACE_REMOTE  the rclone remote and bucket (default ovhcloud-uk:intake-archive-bucket)
set -euo pipefail
source "$(dirname "$0")/extract-common.sh"

reject_other_samples "$@"
confirm_scope 100
run_observing 100 --remote "${TRACE_REMOTE:-ovhcloud-uk:intake-archive-bucket}" "$@"
