#!/usr/bin/env bash
#
# yuiolink-invite -- make, list and revoke invites to share files, on the
# server. Runs `yuiolink-server invite` as the service's user with the service's
# own settings, so it works on the same database and prints the right address.
#
# Needs systemd-run (systemd) and root.
set -euo pipefail
IFS=$'\n\t'
shopt -s nullglob

BIN="/usr/local/bin/yuiolink-server"
SETTINGS="/etc/yuiolink/yuiolink.env"

if (( EUID != 0 )); then
    printf 'error: run this as root\n' >&2
    exit 1
fi
for needed in "${BIN}" "${SETTINGS}"; do
    [[ -e "${needed}" ]] || { printf 'error: %s is missing\n' "${needed}" >&2; exit 1; }
done

exec systemd-run --quiet --pipe --wait --collect \
    --property=User=yuiolink --property=Group=yuiolink \
    --property="EnvironmentFile=${SETTINGS}" \
    -- "${BIN}" invite "$@"
