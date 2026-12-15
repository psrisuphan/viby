#!/usr/bin/env bash
set -euo pipefail

expected=$(sed -nE 's/^channel = "([0-9]+\.[0-9]+\.[0-9]+)"[[:space:]]*$/\1/p' rust-toolchain.toml)
if [[ ! "$expected" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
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
