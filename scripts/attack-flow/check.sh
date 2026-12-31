#!/usr/bin/env bash
# Run from the repository root. Build and validate only synthetic reports.
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export RAN_ATTACK_FLOW_DIR="$tmp/fixtures"
mkdir "$RAN_ATTACK_FLOW_DIR"
cargo run --locked -p app --example attack-flow-fixtures -- "$RAN_ATTACK_FLOW_DIR"

mitre=5f904bb759786d57268e0517a360add8a8c50243
oasis=c4f8d589acf2bdb3783655c89e0ffb6e150006ae
curl --retry 3 -fsSL "https://codeload.github.com/center-for-threat-informed-defense/attack-flow/tar.gz/$mitre" -o "$tmp/mitre.tgz"
curl --retry 3 -fsSL "https://codeload.github.com/oasis-open/cti-stix2-json-schemas/tar.gz/$oasis" -o "$tmp/stix.tgz"
echo "a3a698364bf01e7421893e022295bc9f56e4c7322918f783a4bde1e1eab2b06d  $tmp/mitre.tgz" | shasum -a 256 -c -
tar -xzf "$tmp/mitre.tgz" -C "$tmp"
source_dir="$tmp/attack-flow-$mitre"
python3 -m venv "$tmp/env"
"$tmp/env/bin/python" -m pip install -q --require-hashes -r scripts/attack-flow/requirements.txt
"$tmp/env/bin/python" scripts/attack-flow/validate.py "$RAN_ATTACK_FLOW_DIR" \
    "$source_dir/stix/attack-flow-schema-2.0.0.json" "$tmp/stix.tgz"

builder="$source_dir/src/attack_flow_builder"
spec=src/assets/configuration/AttackFlowPublisher/Ran.spec.ts
cp scripts/attack-flow/builder.spec.ts "$builder/$spec"
cd "$builder"
npm ci --ignore-scripts --no-audit --no-fund
./node_modules/.bin/vitest run "$spec"
