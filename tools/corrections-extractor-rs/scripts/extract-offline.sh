#!/usr/bin/env bash
# Makes the output again of what the store holds, reading no archive: for a change to a merge or
# a writer.
#
# Usage: scripts/extract-offline.sh [EXTRACTOR ARGS...]
source "$(dirname "$0")/extract-common.sh"

exec "$bin" --offline "$@"
