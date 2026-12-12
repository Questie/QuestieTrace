#!/usr/bin/env bash
# Makes the output again of what the store holds, reading no archive: for a change to a merge or
# a writer. Refuses to run when the observer version changed, as the store then holds nothing of
# it: run extract.sh or extract-sample.sh first.
#
# Usage: scripts/extract-offline.sh [EXTRACTOR ARGS...]
set -euo pipefail
source "$(dirname "$0")/extract-common.sh"

if ! compgen -G "$store/observations-*-$version.sqlite3" >/dev/null; then
  echo "The observer version changed: $store holds no observations of version $version." >&2
  echo "Run scripts/extract.sh or scripts/extract-sample.sh first." >&2
  exit 1
fi
exec "$bin" --offline "$@"
