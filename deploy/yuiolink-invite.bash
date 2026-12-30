#!/usr/bin/env bash
#
# yuiolink-invite -- make, list and revoke invites to share files, on the
# server. Runs `yuiolink-server invite` as the service's user with the service's
# own settings, so it works on the same database and prints the right address.
#
# Over ssh, color takes a terminal on the server's side: ssh -t.
#
# Needs systemd-run (systemd) and root.
set -euo pipefail
IFS=$'\n\t'
shopt -s nullglob

BIN="/usr/local/bin/yuiolink-server"
SETTINGS="/etc/yuiolink/yuiolink.env"

# What went wrong, in the marks and color yuiolink-server uses itself.
refuse() {
    local red='' off=''
    if [[ -t 2 && -z "${NO_COLOR:-}" && "${TERM:-}" != dumb ]]; then
        red=$'\e[1;31m' off=$'\e[0m'
    fi
    printf '%s\u2717%s %s\n' "${red}" "${off}" "$1" >&2
    exit 1
}

if (( EUID != 0 )); then
    refuse 'Run this as root.'
fi
for needed in "${BIN}" "${SETTINGS}"; do
    [[ -e "${needed}" ]] || refuse "This is missing: ${needed}"
done

# The service starts with an environment of its own, so what turns color off is
# handed on. Its output is this terminal itself (--pipe), which it can tell.
exec systemd-run --quiet --pipe --wait --collect \
    --property=User=yuiolink --property=Group=yuiolink \
    --property="EnvironmentFile=${SETTINGS}" \
    --setenv="NO_COLOR=${NO_COLOR:-}" --setenv="TERM=${TERM:-dumb}" \
    -- "${BIN}" invite "$@"
