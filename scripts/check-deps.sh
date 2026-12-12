#!/bin/sh
# Check the locked dependencies against the RustSec advisory database before a
# release: fails on any known vulnerability not listed (with its reason) in
# .cargo/audit.toml. Unmaintained and yanked crates are printed, not fatal.
# Needs cargo-audit (cargo install cargo-audit) and network access for the database.
set -u
cd "$(dirname "$0")/.." || exit 1
if ! cargo audit --version >/dev/null 2>&1; then
  echo "FAIL: cargo-audit is not installed (cargo install cargo-audit)" >&2
  exit 1
fi
cargo audit || { echo "FAIL: dependency advisories (above); update the crates or, if one cannot apply, list it with the reason in .cargo/audit.toml" >&2; exit 1; }
echo "dependencies: no open advisories"
