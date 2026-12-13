#!/usr/bin/env bash
# Generate a signed reference bundle of the synthetic phantom in OUT_DIR:
#   OUT_DIR/bundle/            signed case bundle (manifest.json, manifest.sig, blobs/)
#   OUT_DIR/public_key.json    public key with its key_id (trust-store entry)
#   OUT_DIR/public_key.hex     the same public key as 64 hexadecimal characters
# The signing key is ephemeral: it is created in a temporary directory outside the
# repository and deleted when the script exits. Default phantom parameters, fixed
# created_at: between runs the manifest differs only in signing.key_id (new key each run).
#
# Usage: scripts/make_reference_bundle.sh OUT_DIR
# Environment: PYTHON (default: the component's .venv/bin/python).
set -euo pipefail

if [ "$#" -ne 1 ]; then
    echo "usage: $0 OUT_DIR" >&2
    exit 2
fi

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
python="${PYTHON:-$here/../.venv/bin/python}"
out="$1"

if [ -e "$out" ] && [ -n "$(ls -A "$out" 2>/dev/null)" ]; then
    echo "error: $out exists and is not empty" >&2
    exit 1
fi
mkdir -p "$out"
out="$(cd "$out" && pwd)"

work="$(mktemp -d "${TMPDIR:-/tmp}/starkpel-refbundle.XXXXXX")"
trap 'rm -rf "$work"' EXIT

run() { "$python" -m starkpel_pipeline "$@"; }

run keys generate --out "$work/keys" >/dev/null
run phantom --out "$work/draft" >/dev/null
run bundle --in "$work/draft" --key "$work/keys/bundle_signing.key" \
    --out "$out/bundle" --created-at 2026-01-15T14:30:00Z >/dev/null
cp "$work/keys/bundle_signing.pub.json" "$out/public_key.json"
cp "$work/keys/bundle_signing.pub.hex" "$out/public_key.hex"
run verify --bundle "$out/bundle" --pubkey "$out/public_key.json"

echo "reference bundle: $out/bundle"
echo "public key:       $out/public_key.json ($out/public_key.hex)"
echo "Rust cross test (from the edge/ directory):"
echo "  STARKPEL_PIPELINE_BUNDLE=$out/bundle STARKPEL_PIPELINE_PUBLIC_KEY_HEX=\$(cat $out/public_key.hex) cargo test -p starkpel-scene --test pipeline_bundle"
