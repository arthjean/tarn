#!/usr/bin/env bash
# US-008, A5 part: does reducing debuginfo shrink a debug build-dir by >= 20%?
#
# Builds Paneflow's default member twice from the same commit, into separate
# build-dirs: once with the workspace's own settings (baseline), once with the
# A5 settings ([profile.dev] debug = "line-tables-only",
# [profile.dev.package."*"] debug = false) given as Cargo config overrides.
# Neither Paneflow's files nor ~/.cargo/config.toml are modified.
#
# Usage: us-008-a5.sh <paneflow repo> <scratch dir outside $HOME>
set -euo pipefail
repo=$1
scratch=$2
src=$scratch/paneflow
commit=$(git -C "$repo" rev-parse HEAD)

rm -rf "$scratch"
mkdir -p "$src"
git -C "$repo" archive "$commit" | tar -x -C "$src"
# Paneflow links reviewed prebuilt native libraries (libghostty, conpty)
# that git does not track; copy every ignored path under native/ from the
# repository (read only), as its build scripts require.
git -C "$repo" ls-files --others --ignored --exclude-standard --directory native |
  while read -r path; do
    mkdir -p "$src/$(dirname "$path")"
    cp -r "$repo/$path" "$src/$(dirname "$path")/"
  done

# Keep builds out of the shared target-dir the global config sets.
unset RUSTC_WRAPPER CARGO_BUILD_RUSTC_WRAPPER RUSTFLAGS CARGO_ENCODED_RUSTFLAGS
cd "$src"
(cd "$src" && cargo fetch --locked >/dev/null)
toolchain=$(cargo -V)

build() { # name, extra cargo args...
  local name=$1; shift
  local start end
  start=$(date +%s)
  CARGO_TARGET_DIR="$scratch/$name/target" CARGO_BUILD_BUILD_DIR="$scratch/$name/build" \
    cargo build --locked --offline "$@" >"$scratch/$name.log" 2>&1
  end=$(date +%s)
  echo "$name seconds $((end - start))"
}

build baseline
build a5 --config 'profile.dev.debug="line-tables-only"' --config 'profile.dev.package."*".debug=false'

size() { du -sb "$1" | cut -f1; }
echo "commit $commit"
echo "toolchain $toolchain"
for name in baseline a5; do
  echo "$name build-dir bytes $(size "$scratch/$name/build")"
  echo "$name target-dir bytes $(size "$scratch/$name/target")"
  for sub in "$scratch/$name/build"/debug/*/; do
    echo "$name build-dir/$(basename "$sub") bytes $(size "$sub")"
  done
done
