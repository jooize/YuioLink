#!/usr/bin/env bash
#
# certificate.bash -- makes the certificate for localhost that the tools here
# share, unless there is one good for another week, and prints its directory.
set -euo pipefail
IFS=$'\n\t'
shopt -s nullglob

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
    printf 'Made a certificate for localhost. Your browser will warn about it once.\n' >&2
fi
printf '%s\n' "${state}"
