#!/usr/bin/env bash
set -euo pipefail

track="${1:-neutral-atom}"
window_bits="${2:-1}"
shots="${3:-64}"
case "${track}" in
  neutral-atom) crate="neutral_atom" ;;
  trapped-ion) crate="trapped_ion" ;;
  superconducting) crate="superconducting" ;;
  *) echo "unknown track '${track}'" >&2; exit 2 ;;
esac

root="$(cd "$(dirname "$0")/.." && pwd -P)"
artifact_dir="${root}/artifacts"
artifact="${artifact_dir}/${track}-w${window_bits}.bin"
score="${artifact_dir}/${track}-w${window_bits}-score.json"
seed="${SAMPLE_SEED:-0000000000000000000000000000000000000000000000000000000000000000}"
mkdir -p "${artifact_dir}"

cd "${root}"
HARDWARE_WINDOW_BITS="${window_bits}" ARTIFACT_PATH="${artifact}" \
  RUSTFLAGS="${RUSTFLAGS:--Awarnings}" cargo run --release --quiet -p "${crate}"
RUSTFLAGS="${RUSTFLAGS:--Awarnings}" cargo run --release --quiet \
  -p hardware_challenge_harness --bin eval -- \
  --track "${track}" --artifact "${artifact}" --output "${score}" \
  --shots "${shots}" --allow-reduced --sample-seed "${seed}"
