#!/bin/sh
# Build from committed sources, with a directory context supported by both Docker builders.
set -eu
repo=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
mkdir "$scratch/src"
git -C "$repo" archive -o "$scratch/sources.tar" HEAD Cargo.toml Cargo.lock crates
tar -xf "$scratch/sources.tar" -C "$scratch/src"
docker build -f "$scratch/src/crates/orca-relay-edge/Dockerfile" "$@" "$scratch/src"
