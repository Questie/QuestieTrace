# Sourced by extract.sh, extract-offline.sh and extract-sample.sh: builds the extractor, and asks
# before a run whose observer version has no file in the store yet.
#
# The store is $TRACE_STORE_DIR, or observation-store: pass no --store to the scripts.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
bin="target/release/corrections-extractor-rs"

cargo build --release --bin corrections-extractor-rs

# A changed observer starts the store anew: the run observes every submission again, which for
# the whole archive takes more than an hour and, from the bucket, downloads all of it.
confirm_observer_version() {
  local store="${TRACE_STORE_DIR:-observation-store}"
  local version
  version="$("$bin" --observer-version)"
  if compgen -G "$store/observations-*-$version.sqlite3" >/dev/null; then
    return
  fi
  echo "The observer version changed: $store has no observations of version $version yet." >&2
  echo "The run observes every submission again (an offline run refuses to run without them)." >&2
  local answer
  read -r -p "Type 'yes' to run anyway: " answer || true
  if [[ "$answer" != "yes" ]]; then
    echo "Aborted." >&2
    exit 1
  fi
}

confirm_observer_version
