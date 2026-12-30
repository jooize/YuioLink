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
state="${XDG_STATE_HOME:-${HOME}/.local/state}/yuiolink-https"
umask 077
mkdir -p -- "${state}"

# A new certificate means a new warning in the browser, so keep the old one until
# its last week.
if ! [[ -s "${state}/key.pem" && -s "${state}/cert.pem" ]] ||
    ! openssl x509 -checkend 604800 -noout -in "${state}/cert.pem" >/dev/null; then
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
        -sha256 -days 365 -config "${here}/cert.cnf" \
        -keyout "${state}/key.new" -out "${state}/cert.new" 2>/dev/null || {
        printf 'error: openssl could not make the certificate\n' >&2
        exit 1
    }
    mv -- "${state}/key.new" "${state}/key.pem"
    mv -- "${state}/cert.new" "${state}/cert.pem"
    printf 'Made a certificate for localhost. Your browser will warn about it once.\n'
fi

printf 'https://localhost:8443 -> http://127.0.0.1:8080 (Ctrl-C stops it)\n'
export YUIOLINK_HTTPS_STATE="${state}"
exec caddy run --config "${here}/Caddyfile" --adapter caddyfile
