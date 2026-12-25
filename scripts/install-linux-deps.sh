#!/usr/bin/env bash
# Usage: install-linux-deps.sh <deb-dir>
# Installs the Tauri build dependencies from <deb-dir> when it holds a complete
# set of packages. Otherwise downloads them there first, so CI can cache them.
set -euo pipefail

deb_dir="${1:?usage: install-linux-deps.sh <deb-dir>}"
mirror_list="${APT_MIRROR_LIST:-/etc/apt/apt-mirrors.txt}"
mirror_limit="${APT_MIRROR_LIMIT:-120}"
packages=(
  build-essential
  curl
  file
  libasound2-dev
  libayatana-appindicator3-dev
  libgtk-3-dev
  libssl-dev
  libwebkit2gtk-4.1-dev
  libxdo-dev
  librsvg2-dev
  patchelf
  wget
)

# Using <deb-dir> as apt's archive makes it reuse packages that its index lists too.
apt_install() {
  sudo "${limit[@]}" apt-get install -y -o "Dir::Cache::archives=$deb_dir" "$@"
}

install_cached() {
  compgen -G "$deb_dir/*.deb" >/dev/null || return 1
  # --no-download also rejects local files, so a dead proxy keeps apt offline.
  # An incomplete set then fails at once instead of using the slow mirror.
  apt_install \
    -o Acquire::http::Proxy=http://127.0.0.1:1 \
    -o Acquire::https::Proxy=http://127.0.0.1:1 \
    -o Acquire::Retries=0 \
    "$deb_dir"/*.deb || return 1
  dpkg -s "${packages[@]}" >/dev/null
}

download() {
  sudo "${limit[@]}" apt-get update && apt_install --download-only "${packages[@]}"
}

limit=(env)
mkdir -p "$deb_dir"
deb_dir="$(cd "$deb_dir" && pwd)"

mkdir -p "$deb_dir/partial"
if install_cached; then
  echo "Installed Linux dependencies from cached packages."
  exit 0
fi

# The runners' default mirror occasionally slows to about 100 kB/s without
# failing, so apt never moves on by itself. Finished downloads are kept.
limit=(timeout "$mirror_limit")
if ! download; then
  limit=(env)
  echo "::warning::The default apt mirror failed or was too slow; using archive.ubuntu.com."
  if [[ -f "$mirror_list" ]]; then
    echo "http://archive.ubuntu.com/ubuntu/" | sudo tee "$mirror_list" >/dev/null
  fi
  download
fi
# Never time-limit the install itself: stopping dpkg midway breaks the system.
limit=(env)
apt_install "${packages[@]}"

# The cache is saved without root, so drop apt's private files.
sudo rm -rf "$deb_dir/partial" "$deb_dir/lock"
sudo chown -R "$(id -u):$(id -g)" "$deb_dir"
echo "Installed Linux dependencies from new downloads."
