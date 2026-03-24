#!/usr/bin/env bash
# bisect.sh — Automated bisection of aws-sdk-s3 versions for PutObject stall.
#
# Iterates over the critical version range, rewrites Cargo.toml for each pin,
# builds, runs the repro binary, and collects results.
#
# Prerequisites:
#   - AWS credentials configured (env vars, ~/.aws/credentials, or IAM role)
#   - REPRO_BUCKET set to a writable S3 bucket
#   - Rust toolchain installed
#
# Usage:
#   export REPRO_BUCKET=my-test-bucket
#   export AWS_REGION=us-west-2
#   ./bisect.sh
#
# Override the idle gap (default 45s) to speed up testing:
#   REPRO_IDLE_SECS=10 ./bisect.sh

set -euo pipefail

if [[ -z "${REPRO_BUCKET:-}" ]]; then
  echo "ERROR: Set REPRO_BUCKET to an S3 bucket you have write access to." >&2
  exit 1
fi

VERSIONS=(
  "1.95.0"    # oldest version from the bisection
  "1.113.0"   # just before checksum interceptor refactor (1.114.0)
  "1.114.0"   # checksum interceptor refactored
  "1.119.0"   # version from our lockfile
  "1.121.0"   # last broken version
  "1.122.0"   # first fixed version (smithy-rs #4484, checksums 0.64.x)
  "1.123.0"   # aws-chunked changes
  "1.127.0"   # latest at time of investigation
)

IDLE="${REPRO_IDLE_SECS:-45}"
CARGO_TOML="Cargo.toml"
RESULTS_FILE="bisect-results.txt"

printf "%-14s  %-28s  %-12s  %-12s  %s\n" \
  "aws-sdk-s3" "aws-smithy-checksums" "from(Vec)" "from_path" "Verdict" \
  | tee "$RESULTS_FILE"
printf "%s\n" "$(printf '─%.0s' {1..90})" | tee -a "$RESULTS_FILE"

for ver in "${VERSIONS[@]}"; do
  echo
  echo "══════════════════════════════════════════════════════════"
  echo "  Testing aws-sdk-s3 = ${ver}"
  echo "══════════════════════════════════════════════════════════"

  # Rewrite the version pin
  sed -i "s/^aws-sdk-s3 = .*/aws-sdk-s3 = \"=${ver}\"/" "$CARGO_TOML"

  # Delete lockfile so cargo resolves fresh transitive deps
  rm -f Cargo.lock

  # Build
  if ! cargo build --release 2>&1; then
    printf "%-14s  %-28s  %-12s  %-12s  %s\n" \
      "$ver" "?" "BUILD FAIL" "BUILD FAIL" "SKIP" \
      | tee -a "$RESULTS_FILE"
    continue
  fi

  # Extract resolved aws-smithy-checksums version from lockfile
  checksums_ver=$(
    grep -A2 'name = "aws-smithy-checksums"' Cargo.lock \
    | grep 'version' | head -1 | sed 's/.*"\(.*\)".*/\1/'
  ) || checksums_ver="?"

  # Run the reproducer and capture output
  output=$(
    REPRO_IDLE_SECS="$IDLE" \
    REPRO_KEY_PREFIX="bisect-${ver}" \
    cargo run --release 2>&1
  ) || true

  # Parse results from output
  mem_result="?"
  file_result="?"
  verdict="?"

  if echo "$output" | grep -q '\[Test 1\]'; then
    line=$(echo "$output" | grep -A3 '\[Test 1\]' | grep 'result:')
    if echo "$line" | grep -q 'OK'; then
      secs=$(echo "$line" | sed 's/.*(\(.*\)s).*/\1/')
      mem_result="${secs}s ✅"
    else
      secs=$(echo "$line" | sed 's/.*(\(.*\)s).*/\1/')
      mem_result="${secs}s ❌"
    fi
  fi

  if echo "$output" | grep -q '\[Test 2\]'; then
    line=$(echo "$output" | grep -A3 '\[Test 2\]' | grep 'result:')
    if echo "$line" | grep -q 'OK'; then
      secs=$(echo "$line" | sed 's/.*(\(.*\)s).*/\1/')
      file_result="${secs}s ✅"
      verdict="FIXED"
    else
      secs=$(echo "$line" | sed 's/.*(\(.*\)s).*/\1/')
      file_result="${secs}s ❌"
      verdict="BROKEN"
    fi
  fi

  printf "%-14s  %-28s  %-12s  %-12s  %s\n" \
    "$ver" "$checksums_ver" "$mem_result" "$file_result" "$verdict" \
    | tee -a "$RESULTS_FILE"
done

echo
echo "Results saved to ${RESULTS_FILE}"

# Restore Cargo.toml to the default broken version for manual testing
sed -i "s/^aws-sdk-s3 = .*/aws-sdk-s3 = \"=1.119.0\"/" "$CARGO_TOML"
rm -f Cargo.lock
