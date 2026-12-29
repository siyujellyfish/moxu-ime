#!/usr/bin/env bash
# Windows Git Bash; no API credentials or network calls. A previously verified
# baseline is recorded by the batch owner, never inferred from the previous push.
set -euo pipefail

reset() {
  full=false
  core=false resources=false learning=false host=false service=false ui=false translation=false
}
all() {
  full=true
  core=true resources=true learning=true host=true service=true ui=true translation=true
}
route() {
  case "$1" in
    docs/phase3/validation-base.txt|docs/*.md|README.md|CONTRIBUTING.md|AGENTS.md) ;;
    crates/moxu-core/src/input.rs|crates/moxu-core/src/phonetic.rs|crates/moxu-core/src/language.rs)
      core=true
      if [ "$risk" != internal ]; then learning=true; host=true; service=true; fi ;;
    crates/moxu-core/src/snapshot.rs|crates/moxu-core/src/lexicon.rs|crates/moxu-core/src/fst.rs|crates/moxu-core/src/lib.rs|crates/moxu-core/Cargo.toml)
      core=true; resources=true; learning=true; host=true; service=true ;;
    crates/moxu-core/examples/*|crates/moxu-resources/*|resources/*)
      core=true; resources=true
      if [ "$risk" != internal ]; then learning=true; service=true; host=true; fi ;;
    spikes/learning/*|crates/moxu-learning/*)
      learning=true; core=true
      if [ "$risk" != internal ]; then service=true; fi ;;
    crates/moxu-tsf/*)
      host=true; service=true
      if [ "$risk" != internal ]; then ui=true; fi ;;
    spikes/ipc/*|crates/moxu-ipc/*|crates/moxu-service/*)
      service=true; host=true; learning=true ;;
    spikes/native-ui/*|spikes/settings/*|spikes/gpui/*|crates/moxu-ui/*|crates/moxu-settings/*)
      ui=true
      if [ "$risk" != internal ]; then host=true; service=true; fi ;;
    spikes/marian/*|spikes/nmt/*|crates/moxu-translation/*)
      translation=true
      if [ "$risk" != internal ]; then service=true; fi ;;
    *) all ;;
  esac
}
# Windows checkout may convert the single record to CRLF. Strip only
# the line-ending CR; reject additional records or invalid fields.
parse_baseline() {
  local file="$1" line
  local -a records=()
  base=""
  risk=interface
  [ -f "$file" ] || return 1
  mapfile -t records < "$file" || return 1
  [ "${#records[@]}" -eq 1 ] || return 1
  line="${records[0]%
  reset; route crates/moxu-core/src/input.rs
  test "$core/$resources/$learning/$host/$service/$ui/$translation/$full" = true/false/false/false/false/false/false/false
  route crates/moxu-resources/src/lib.rs
  test "$core/$resources/$full" = true/true/false
  reset; risk=interface; route crates/moxu-core/src/input.rs
  test "$core/$learning/$host/$service/$resources" = true/true/true/true/false
  reset; risk=internal; route crates/moxu-core/src/snapshot.rs
  test "$core/$resources/$learning/$host/$service/$full" = true/true/true/true/true/false
  reset; route spikes/settings/src/lib.rs
  test "$ui/$core/$host" = true/false/false
  reset; route docs/phase3/checkpoints/p3-core.md
  test "$core/$full" = false/false
  route .github/workflows/extended.yml
  test "$full/$translation/$ui" = true/true/true
  reset; route unknown/new.rs
  test "$full/$core/$resources" = true/true/true
  echo 'Zone routing representative cases: PASS'
}
self_test
if [ "${1:-}" = --self-test ]; then exit 0; fi
reset
head="$(git rev-parse HEAD)"
base=""
risk=interface
if [ "${REQUESTED_SCOPE:-full}" != auto ]; then
  echo 'Full milestone validation requested'
  all
elif ! parse_baseline docs/phase3/validation-base.txt; then
  echo 'Missing or malformed verified baseline record: full fallback'
  all
elif ! git cat-file -e "$base^{commit}" 2>/dev/null; then
  echo 'Verified baseline object unavailable: full fallback'
  all
elif ! git merge-base --is-ancestor "$base" "$head"; then
  echo 'Verified baseline is not an ancestor: full fallback'
  all
else
  diff_file="$(mktemp)"
  trap 'rm -f "$diff_file"' EXIT
  if git diff --name-only --no-renames -z "$base" "$head" > "$diff_file"; then
    while IFS= read -r -d '' path; do
      route "$path"
    done < "$diff_file"
  else
    echo 'Unable to determine cumulative changes: full fallback'
    all
  fi
fi
if [ "${RESOURCE_SCALE:-false}" = true ]; then core=true; resources=true; fi
echo "Validation scope: head=$head baseline=$base risk=$risk"
for zone in full core resources learning host service ui translation; do
  echo "$zone=${!zone}"
  echo "$zone=${!zone}" >> "$GITHUB_OUTPUT"
done
\r'}"
  if [[ "$line" =~ ^([0-9a-f]{40}|[0-9a-f]{64})\ (internal|interface)$ ]]; then
    base="${BASH_REMATCH[1]}"
    risk="${BASH_REMATCH[2]}"
    return 0
  fi
  return 1
}
self_test() {
  local fixture test_sha
  fixture="$(mktemp)"
  test_sha="$(printf '%064d' 1)"
  printf '%s interface\r\n' "$test_sha" > "$fixture"
  parse_baseline "$fixture"
  test "$base/$risk" = "$test_sha/interface"
  printf '%s internal\n' "$test_sha" > "$fixture"
  parse_baseline "$fixture"
  test "$base/$risk" = "$test_sha/internal"
  printf '%s internal\nextra\n' "$test_sha" > "$fixture"
  if parse_baseline "$fixture"; then rm -f "$fixture"; return 1; fi
  rm -f "$fixture"
  risk=internal
  reset; route crates/moxu-core/src/input.rs
  test "$core/$resources/$learning/$host/$service/$ui/$translation/$full" = true/false/false/false/false/false/false/false
  route crates/moxu-resources/src/lib.rs
  test "$core/$resources/$full" = true/true/false
  reset; risk=interface; route crates/moxu-core/src/input.rs
  test "$core/$learning/$host/$service/$resources" = true/true/true/true/false
  reset; risk=internal; route crates/moxu-core/src/snapshot.rs
  test "$core/$resources/$learning/$host/$service/$full" = true/true/true/true/true/false
  reset; route spikes/settings/src/lib.rs
  test "$ui/$core/$host" = true/false/false
  reset; route docs/phase3/checkpoints/p3-core.md
  test "$core/$full" = false/false
  route .github/workflows/extended.yml
  test "$full/$translation/$ui" = true/true/true
  reset; route unknown/new.rs
  test "$full/$core/$resources" = true/true/true
  echo 'Zone routing representative cases: PASS'
}
self_test
if [ "${1:-}" = --self-test ]; then exit 0; fi
reset
head="$(git rev-parse HEAD)"
base=""
risk=interface
extra=""
if [ -f docs/phase3/validation-base.txt ]; then
  read -r base risk extra < docs/phase3/validation-base.txt || true
fi
if [ "${REQUESTED_SCOPE:-full}" != auto ]; then
  echo 'Full milestone validation requested'
  all
elif [[ ! "$base" =~ ^([0-9a-f]{40}|[0-9a-f]{64})$ ]] ||
     [[ "$risk" != internal && "$risk" != interface ]] ||
     [ -n "$extra" ] ||
     ! git cat-file -e "$base^{commit}" 2>/dev/null ||
     ! git merge-base --is-ancestor "$base" "$head"; then
  echo 'Missing/invalid/non-ancestor verified baseline: full fallback'
  all
else
  diff_file="$(mktemp)"
  trap 'rm -f "$diff_file"' EXIT
  if git diff --name-only --no-renames -z "$base" "$head" > "$diff_file"; then
    while IFS= read -r -d '' path; do
      route "$path"
    done < "$diff_file"
  else
    echo 'Unable to determine cumulative changes: full fallback'
    all
  fi
fi
if [ "${RESOURCE_SCALE:-false}" = true ]; then core=true; resources=true; fi
echo "Validation scope: head=$head baseline=$base risk=$risk"
for zone in full core resources learning host service ui translation; do
  echo "$zone=${!zone}"
  echo "$zone=${!zone}" >> "$GITHUB_OUTPUT"
done
