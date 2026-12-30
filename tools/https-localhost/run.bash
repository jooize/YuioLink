#!/usr/bin/env bash
#
# https-localhost -- HTTPS in front of a YuioLink server on this machine:
# https://localhost:8443 to 127.0.0.1:8080. Leave it running; the server behind
# it can stop and start as it likes.
#
# Needs caddy and openssl (`nix develop .#https` has both).
set -euo pipefail
IFS=$'\n\t'
shopt -s nullglob

usage() {
    cat <<'USAGE'
usage: run.bash [-h | --help]

Serves https://localhost:8443 and passes it on to http://127.0.0.1:8080, from
this machine only. Stop it with Ctrl-C.

The certificate is made on the first run, for localhost alone, and lasts a year.
Nothing on this machine is told to trust it, so a browser warns the first time.
It is kept in $XDG_STATE_HOME/yuiolink-https (~/.local/state/yuiolink-https).
USAGE
}

case "${1-}" in
    '') ;;
    -h | --help) usage; exit 0 ;;
    *) printf 'error: unknown argument: %s\n\n' "$1" >&2; usage >&2; exit 2 ;;
esac

for needed in caddy openssl; do
    command -v "${needed}" >/dev/null || {
        printf 'error: %s is not installed; run this in: nix develop .#https\n' "${needed}" >&2
        exit 1
    }
done

here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
state="$("${here}/certificate.bash")"

printf 'https://localhost:8443 -> http://127.0.0.1:8080 (Ctrl-C stops it)\n'
export YUIOLINK_HTTPS_STATE="${state}"
exec caddy run --config "${here}/Caddyfile" --adapter caddyfile
