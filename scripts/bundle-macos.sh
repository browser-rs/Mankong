#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

cargo run --bin mankong-bundle -- mankong-desktop target/bundle
open target/bundle/mankong-desktop.app
