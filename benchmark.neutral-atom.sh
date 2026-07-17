#!/usr/bin/env bash
set -euo pipefail
exec "$(dirname "$0")/benchmark.sh" neutral-atom "$@"
