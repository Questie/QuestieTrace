#!/usr/bin/env bash
# Runs the extractor over the whole archive, downloading what is new from the bucket.
#
# Usage: scripts/extract.sh [EXTRACTOR ARGS...]
#   TRACE_REMOTE  the rclone remote and bucket (default ovhcloud-uk:intake-archive-bucket)
source "$(dirname "$0")/extract-common.sh"

exec "$bin" --remote "${TRACE_REMOTE:-ovhcloud-uk:intake-archive-bucket}" "$@"
