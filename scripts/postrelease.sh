#!/usr/bin/env bash
set -euo pipefail

# The version hook stays local. Qualification and packaging also stay local;
# the explicit release.yml dispatch publishes through the npm trusted publisher.
# Once the package exists, use --install for one install and normal handover.
VERSION="${npm_package_version:-$(sed -nE 's/^version = "([^"]+)"$/\1/p' "$(dirname "$0")/../crates/gmaxd/Cargo.toml")}"
[ -n "$VERSION" ] || { echo "Missing native package version" >&2; exit 1; }
TAG="v${VERSION}"

# A host whose daemon is the gmax.service systemd user unit must get the new
# build where that unit loads it from, which need not be `npm prefix -g`, and the
# handover must go through systemd so the daemon stays inside the unit's cgroup
# and limits. Hosts without systemd, a user bus or the unit keep the plain path.
# The unit runs a CLI link under <prefix>/bin (gmax or grepmax).
# Legacy direct binary pins and Node entrypoints require explicit migration.
UNIT=""
UNIT_ACTIVE=""
UNIT_PREFIX=""
UNIT_NODE_DIR=""
UNIT_NPM="npm"
unit_prop() {
  systemctl --user show gmax.service -p "$1" --value 2>/dev/null || true
}
detect_unit() {
  if [ -f "$HOME/Library/LaunchAgents/com.grepmax.gmax.plist" ]; then
    echo "A launch agent owns this daemon. Use --install --migrate-service --prefix /absolute/prefix." >&2
    exit 1
  fi
  if ! command -v systemctl >/dev/null 2>&1 || [ "$(unit_prop LoadState)" != "loaded" ]; then
    if [ -e "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/gmax.service" ]; then
      echo "Cannot inspect the configured gmax.service. Leaving it untouched." >&2
      exit 1
    fi
    return 0
  fi
  UNIT_ACTIVE="$(unit_prop ActiveState)"
  local exec_start entry program node dir
  UNIT="gmax.service"
  exec_start="$(unit_prop ExecStart)"
  program="$(printf '%s\n' "${exec_start}" | sed -nE 's/.*path=([^ ;]+).*/\1/p' | head -n 1 || true)"
  entry="$(printf '%s\n' "${exec_start}" | grep -oE '[^ ;"=]*/lib/node_modules/grepmax/dist/bin\.js' | head -n 1 || true)"
  if [ -n "${entry}" ]; then
    echo "Legacy gmax.service still runs ${entry}. Migrate ExecStart with --install --migrate-service --prefix /absolute/prefix." >&2
    exit 1
  elif [[ "$program" == /*/lib/node_modules/grepmax/dist/gmax ]] && [ -f "$program" ]; then
    UNIT_PREFIX="${program%/lib/node_modules/grepmax/dist/gmax}"
  elif [ "${program#/}" != "${program}" ] && [[ "${program##*/}" =~ ^(gmax|grepmax)$ ]] && [ "$(basename "$(dirname "${program}")")" = "bin" ] \
    && [ -d "$(dirname "$(dirname "${program}")")/lib/node_modules/grepmax" ]; then
    UNIT_PREFIX="$(dirname "$(dirname "${program}")")"
    # No node in this ExecStart: take npm from the first directory on the
    # unit's PATH that has one, which the unit writer puts node's first.
    for dir in $(unit_prop Environment | tr ' ' '\n' | sed -nE 's/^"?PATH=([^"]*)"?$/\1/p' | head -n 1 | tr ':' ' '); do
      if [ -x "${dir}/npm" ]; then node="${dir}/node"; break; fi
    done
  else
    echo "Cannot identify the npm installation for ${UNIT}. Leaving it untouched." >&2
    exit 1
  fi
  if [ -n "${node:-}" ] && [ -x "$(dirname "${node}")/npm" ]; then
    UNIT_NODE_DIR="$(dirname "${node}")"
    UNIT_NPM="${UNIT_NODE_DIR}/npm"
  fi
}

# A plain install must never compete with another package, a direct link,
# an older pinned daemon or a different service configuration.
check_install_paths() {
  local prefix="$1" name config
  if [ -L "$prefix/lib/node_modules/grepmax" ]; then
    echo "Refusing linked npm package in $prefix." >&2
    exit 1
  fi
  for name in gmax grepmax; do
    if [ -L "$prefix/bin/$name" ]; then
      case "$(readlink "$prefix/bin/$name")" in
        ../lib/node_modules/grepmax/dist/bin.js|../lib/node_modules/grepmax/dist/gmax|"$prefix"/lib/node_modules/grepmax/dist/bin.js|"$prefix"/lib/node_modules/grepmax/dist/gmax) continue ;;
        *lib/gmax/current/*) echo "Direct installation owns $prefix/bin/$name. Use scripts/install.sh or a separate npm prefix." >&2 ;;
        *) echo "Pinned or custom $prefix/bin/$name. Inspect with node scripts/migrate-service.cjs --preview --prefix \"$prefix\"." >&2 ;;
      esac
      exit 1
    elif [ -e "$prefix/bin/$name" ]; then
      echo "Refusing to overwrite $prefix/bin/$name." >&2
      exit 1
    fi
  done
  config="$HOME/.gmax/config.json"
  if [ -e "$config" ] && ! node -e 'if (JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).gmaxd) process.exit(1)' "$config"; then
    echo "Inspect config.json and migrate any gmaxd pin before handover." >&2
    exit 1
  fi
}

verify_archive() {
  [ -n "${GMAX_APPROVED_ARCHIVE_SHA256:-}" ] || return 0
  node -e 'const fs = require("node:fs"), crypto = require("node:crypto");
    const actual = crypto.createHash("sha256").update(fs.readFileSync(process.argv[1])).digest("hex");
    if (actual !== process.env.GMAX_APPROVED_ARCHIVE_SHA256) throw Error("Downloaded npm archive differs from approval")' "$ARCHIVE"
}

case "${1:-}" in
  "")
    echo "==> ${TAG} stays local. Prepare the qualified bundle before requesting a draft."
    exit 0
    ;;
  --install)
    if [ "$#" -eq 4 ] && [ "$2" = --migrate-service ] && [ "$3" = --prefix ]; then
      exec node "$(dirname "$0")/migrate-service.cjs" --install --prefix "$4" --version "$VERSION"
    fi
    [ "$#" -eq 1 ] || { echo "Usage: --install [--migrate-service --prefix /absolute/prefix]" >&2; exit 2; }
    detect_unit
    prefix="${UNIT_PREFIX:-$(npm prefix -g)}"
    check_install_paths "$prefix"
    echo "==> Installing published grepmax@${VERSION}"
    # A missing version or failed install is an actionable failure, not a poll loop.
    # Revalidate cached metadata without clearing unrelated npm cache entries.
    PACK_DIR="$(mktemp -d)"
    trap 'rm -rf "${PACK_DIR}"' EXIT
    ARCHIVE="${PACK_DIR}/grepmax-${VERSION}.tgz"
    if [ -n "${UNIT}" ] && [ -n "${UNIT_PREFIX}" ]; then
      echo "    into ${UNIT_PREFIX}, where ${UNIT} loads grepmax from"
      PATH="${UNIT_NODE_DIR:+${UNIT_NODE_DIR}:}${PATH}" "${UNIT_NPM}" pack --min-release-age=0 --prefer-online \
        --pack-destination "${PACK_DIR}" "grepmax@${VERSION}" >/dev/null
      verify_archive
      PATH="${UNIT_NODE_DIR:+${UNIT_NODE_DIR}:}${PATH}" "${UNIT_NPM}" install -g --prefix "${UNIT_PREFIX}" "${ARCHIVE}" --prefer-online
      SERVICE_CLI="${UNIT_PREFIX}/lib/node_modules/grepmax/dist/gmax"
    else
      npm pack --min-release-age=0 --prefer-online --pack-destination "${PACK_DIR}" "grepmax@${VERSION}" >/dev/null
      verify_archive
      npm install -g "${ARCHIVE}" --prefer-online
      SERVICE_CLI="${prefix}/lib/node_modules/grepmax/dist/gmax"
    fi
    ;;
  *)
    echo "Usage: bash scripts/postrelease.sh [--install]" >&2
    exit 2
    ;;
esac

# The initial download may have been deferred by npm policy. Verify the
# installed entry before using it for permission checks or restarting a unit.
if ! INSTALLED="$(cd / && "${SERVICE_CLI}" --version)" || [ "${INSTALLED}" != "${VERSION}" ]; then
  echo "Installed grepmax entry did not report ${VERSION}. Check the GitHub archive download before handover." >&2
  exit 1
fi

# Ask the running daemon what version it is serving, via the same `ping` IPC the
# CLI uses. Prints nothing and returns non-zero if no daemon answers.
daemon_version() {
  "${SERVICE_CLI}" --service-version 2>/dev/null
}

daemon_start_denied() {
  local result
  result="$("${SERVICE_CLI}" --service-start-allowed 2>/dev/null)" || return 0
  [ "${result}" != "allowed" ]
}

# Under the systemd unit the handover is `systemctl --user restart`, which stops
# the daemon within the unit's TimeoutStopSec and starts the new build with the
# unit's limits. An enabled unit that is not running was stopped on purpose.
EXPECTED="${VERSION}"
confirm_version() {
  for i in $(seq 1 30); do
    RUNNING="$(daemon_version || true)"
    if [ "${RUNNING}" = "${EXPECTED}" ]; then
      echo "    daemon serving ${EXPECTED} (confirmed over IPC)"
      return 0
    fi
    if [ "${i}" -eq 30 ]; then
      echo "WARN: daemon reports '${RUNNING:-no response}', expected ${EXPECTED}." >&2
      echo "      Restart manually: $1" >&2
    fi
    sleep 1
  done
}

if daemon_start_denied; then
  echo "==> Host quarantine is active or native approval unavailable — skipping daemon restart"
elif [ -n "${UNIT}" ]; then
  if [ "${UNIT_ACTIVE}" != "active" ]; then
    echo "==> ${UNIT} is not active; skipping restart"
  else
    echo "==> Restarting ${UNIT} onto ${EXPECTED}"
    if systemctl --user restart "${UNIT}"; then
      confirm_version "systemctl --user restart ${UNIT}"
    else
      echo "WARN: systemctl --user restart ${UNIT} failed; the daemon may still run the previous build." >&2
      echo "      Restart manually: systemctl --user restart ${UNIT}" >&2
    fi
  fi
elif daemon_version >/dev/null; then
  echo "==> Restarting daemon onto ${VERSION}"
  # Never fail the release here: the publish is already live and irreversible,
  # so a restart problem is a warning to act on, not a reason to exit non-zero.
  if "${SERVICE_CLI}" watch --daemon -b; then
    # Confirm against the daemon itself, not the binary: `gmax --version` prints
    # what is on PATH, which the install already updated, so it would report
    # success even if the old daemon were still serving the socket. The `ping`
    # IPC reply carries the running daemon's own version.
    for i in $(seq 1 10); do
      RUNNING="$(daemon_version || true)"
      if [ "${RUNNING}" = "${VERSION}" ]; then
        echo "    daemon serving ${VERSION} (confirmed over IPC)"
        break
      fi
      if [ "${i}" -eq 10 ]; then
        echo "WARN: daemon reports '${RUNNING:-no response}', expected ${VERSION}." >&2
        echo "      Restart manually: gmax watch --daemon -b" >&2
      fi
      sleep 1
    done
  else
    echo "WARN: daemon restart failed; the serving version is unconfirmed." >&2
    echo "      Restart manually: gmax watch --daemon -b" >&2
  fi
else
  echo "==> No daemon running — skipping restart"
fi

echo "==> Global package installation for ${TAG} complete"
