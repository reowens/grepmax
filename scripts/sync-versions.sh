#!/usr/bin/env bash
set -euo pipefail

# Sync plugin and marketplace versions with package.json
VERSION=$(node -p "require('./package.json').version")
echo "Syncing version: $VERSION"

# plugin.json
jq --arg v "$VERSION" '.version = $v' plugins/grepmax/.claude-plugin/plugin.json > /tmp/plugin.json.tmp
mv /tmp/plugin.json.tmp plugins/grepmax/.claude-plugin/plugin.json

# The native platform packages ship at the main package's own version.
jq --arg v "$VERSION" '.optionalDependencies |= with_entries(if (.key | startswith("grepmax-")) then .value = $v else . end)' package.json > /tmp/package.json.tmp
mv /tmp/package.json.tmp package.json

# marketplace.json
jq --arg v "$VERSION" '.plugins[0].version = $v' .claude-plugin/marketplace.json > /tmp/marketplace.json.tmp
mv /tmp/marketplace.json.tmp .claude-plugin/marketplace.json

# jq pretty-prints arrays multi-line, which biome's formatter rejects — so the
# release CI `format:check` gate would fail on the very files this script writes
# (this exact issue hollowed the first v0.22.0 cut). Re-format them to biome's
# canonical style here so the version-bump commit is gate-clean.
npx biome format --write \
  package.json \
  plugins/grepmax/.claude-plugin/plugin.json \
  .claude-plugin/marketplace.json

echo "Done. plugin.json and marketplace.json now at v$VERSION"
