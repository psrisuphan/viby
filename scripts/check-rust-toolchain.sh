#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"
if ! expected=$(node "$repo_root/scripts/rust-toolchain.mjs"); then
  echo "Expected one exact Rust channel in rust-toolchain.toml." >&2
  exit 1
fi

for tool in rustc cargo; do
  command -v "$tool"
  # Calling the bare rustup proxy first installs the repo toolchain if missing.
  actual=$("$tool" --version --verbose)
  rustup which --toolchain "$expected" "$tool"
  selected=$(rustup run "$expected" "$tool" --version --verbose)
  printf '%s\n' "$actual"
  if [[ "$actual" != "$selected" ]]; then
    echo "The $tool on PATH does not match Rust $expected." >&2
    exit 1
  fi
done
rustup show active-toolchain
