# Sourced by extract.sh, extract-offline.sh and extract-sample.sh: builds the extractor and
# checks the store before a run. Paths are taken as the extractor takes them: from the directory
# the script is run in.
set -euo pipefail

crate="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
bin="$crate/target/release/corrections-extractor-rs"

cargo build --release --manifest-path "$crate/Cargo.toml" --bin corrections-extractor-rs

# The extractor's options that take a value: the argument after one is its value, whatever it
# reads like (--output ./--sample).
value_options='^--(trace-data|remote|rclone-config|output|sample|threads|store|spill-dir|spill-segment-mib)$'

# The store the extractor will use: a --store among the arguments, else $TRACE_STORE_DIR, else
# observation-store.
store_of() {
  local store="${TRACE_STORE_DIR:-observation-store}"
  while [[ $# -gt 0 ]]; do
    if [[ "$1" == "--store" && $# -gt 1 ]]; then
      store="$2"
    fi
    if [[ "$1" =~ $value_options ]]; then
      shift
    fi
    shift || break
  done
  echo "$store"
}

store="$(store_of "$@")"
version="$("$bin" --observer-version)"
# The percentages of the archive a run of the scripts observed with this version, 100 for all of
# it, one per line.
scopes="$store/.extract-scopes-$version"

# Whether the store holds observations of this version. The store's path is matched literally.
has_observations() {
  local files=("$store"/observations-*-"$version".sqlite3)
  [[ -e "${files[0]}" ]]
}

# Whether a run of this version observed at least PERCENT of the archive.
observed() {
  [[ -f "$scopes" ]] && awk -v wanted="$1" '$1 >= wanted { found = 1 } END { exit !found }' "$scopes"
}

# Asks before a run that observes more of the archive than this observer version has observed:
# after a change to an observer, every submission of the run is observed again, which for the
# whole archive takes more than an hour and, from the bucket, downloads all of it.
confirm_scope() {
  local percent="$1"
  if has_observations && observed "$percent"; then
    return
  fi
  echo "The observer version $version has not observed ${percent}% of the archive in $store yet:" >&2
  echo "the run observes those submissions again." >&2
  local answer
  read -r -p "Type 'yes' to run anyway: " answer || true
  if [[ "$answer" != "yes" ]]; then
    echo "Aborted." >&2
    exit 1
  fi
}

# A run that is recorded decides its sample itself: a forwarded --sample or EXTRACT_SAMPLE would
# run another sample than it confirms and records.
reject_other_samples() {
  local arg skip=false
  for arg in "$@"; do
    if [[ "$skip" == true ]]; then
      skip=false
    elif [[ "$arg" == "--sample" ]]; then
      echo "Pass no --sample: use scripts/extract-sample.sh PERCENT." >&2
      exit 1
    elif [[ "$arg" =~ $value_options ]]; then
      skip=true
    fi
  done
  unset EXTRACT_SAMPLE
}

# Runs the extractor, and remembers PERCENT as observed once it succeeded.
run_observing() {
  local percent="$1"
  shift
  "$bin" "$@"
  mkdir -p "$store"
  echo "$percent" >>"$scopes"
}
