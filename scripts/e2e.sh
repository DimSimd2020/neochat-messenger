#!/usr/bin/env bash
# End-to-end check: real Go server + PostgreSQL + several neocore clients.
# Needs a disposable database in NEOCHAT_TEST_DATABASE_URL (it is wiped).
#
#   NEOCHAT_TEST_DATABASE_URL=postgres://... bash scripts/e2e.sh              # e2e + reinstall suites
#   NEOCHAT_TEST_DATABASE_URL=postgres://... bash scripts/e2e.sh --test reinstall
#   NEOCHAT_TEST_DATABASE_URL=postgres://... bash scripts/e2e.sh spoilers_and_one_time_media
#
# One fresh server per Rust test: registration asks the server to confirm a mailbox, and the
# server allows six of those per hour per IP. The test-only mailbox in the Go test binary
# confirms @example.test itself, so a new process per test is also what keeps the limiter out
# of the way. The same shape runs in CI in .github/workflows/tests.yml.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
: "${NEOCHAT_TEST_DATABASE_URL:?set NEOCHAT_TEST_DATABASE_URL to a disposable PostgreSQL database}"

suites=()
filters=()
while [ $# -gt 0 ]; do
  case "$1" in
    --test)
      [ $# -ge 2 ] || { echo "--test requires a target name (e2e or reinstall)" >&2; exit 2; }
      suites+=("$2")
      shift 2
      ;;
    --test=*)
      suites+=("${1#--test=}")
      shift
      ;;
    *)
      filters+=("$1")
      shift
      ;;
  esac
done
if [ "${#suites[@]}" -eq 0 ]; then
  suites=(e2e reinstall)
fi

total_run=0
failed=()
declare -A matched_filters=()

for suite in "${suites[@]}"; do
  case "$suite" in
    e2e|reinstall) ;;
    *) echo "unknown test target: $suite (expected e2e or reinstall)" >&2; exit 2 ;;
  esac

  cd "$ROOT/core"
  BIN=$(cargo test --test "$suite" --no-run --message-format=json \
    | jq -r 'select(.executable != null) | .executable' | tail -n1)
  [ -n "$BIN" ] || { echo "$suite binary not found (is jq installed?)" >&2; exit 1; }

  mapfile -t ALL_NAMES < <("$BIN" --list --format=terse | sed -n 's/: test$//p')
  if [ "${#filters[@]}" -gt 0 ]; then
    NAMES=()
    for t in "${ALL_NAMES[@]}"; do
      for f in "${filters[@]}"; do
        if [ "$t" = "$f" ]; then
          NAMES+=("$t")
          matched_filters["$f"]=1
          break
        fi
      done
    done
  else
    NAMES=("${ALL_NAMES[@]}")
  fi

  [ "${#NAMES[@]}" -gt 0 ] || continue

  cd "$ROOT/server"
  for t in "${NAMES[@]}"; do
    total_run=$((total_run + 1))
    printf '== %s::%s ' "$suite" "$t"
    log="/tmp/${suite}-${t//[^A-Za-z0-9_.-]/_}.log"
    cmd=$(jq -cn --arg b "$BIN" --arg t "$t" '[$b, $t, "--exact"]')
    if NEOCHAT_NATIVE_TEST_COMMAND="$cmd" go test ./internal/app -run '^TestNativeEmailFlow$' -count=1 -timeout=10m >"$log" 2>&1; then
      echo ok
    else
      echo FAIL
      tail -n 25 "$log"
      failed+=("${suite}::${t}")
    fi
  done
done

for f in "${filters[@]}"; do
  if [ -z "${matched_filters[$f]:-}" ]; then
    echo "test not found: $f" >&2
    exit 1
  fi
done

echo "run: $total_run, failed: ${#failed[@]}"
[ "${#failed[@]}" -eq 0 ]
