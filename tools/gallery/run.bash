#!/usr/bin/env bash
#
# gallery -- every page of YuioLink side by side and live, at
# https://localhost:8444/_gallery/.
#
# Needs caddy and openssl (`nix develop .#https` has both), and a server built
# with `cargo build`.
set -euo pipefail
IFS=$'\n\t'
shopt -s nullglob

usage() {
    cat <<'USAGE'
usage: run.bash [-h | --help]

Shows every page of YuioLink, live, at https://localhost:8444/_gallery/, from
this machine only. Stop it with Ctrl-C.

It runs target/debug/yuiolink-server on 127.0.0.1:8081 with a database of its
own in .tmp/gallery, and starts it again after each `cargo build`. The
certificate is the one tools/https-localhost uses.
USAGE
}

case "${1-}" in
    '') ;;
    -h | --help) usage; exit 0 ;;
    *) printf 'error: unknown argument: %s\n\n' "$1" >&2; usage >&2; exit 1 ;;
esac

for needed in caddy openssl; do
    command -v "${needed}" >/dev/null || {
        printf 'error: %s is not installed; run this in: nix develop .#https\n' "${needed}" >&2
        exit 1
    }
done

here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
top="$(cd -- "${here}/../.." && pwd)"
server="${top}/target/debug/yuiolink-server"
[[ -x "${server}" ]] || {
    printf 'error: there is no server yet; build it: nix develop --command cargo build\n' >&2
    exit 1
}

YUIOLINK_HTTPS_STATE="$("${here}/../https-localhost/certificate.bash")"
work="${top}/.tmp/gallery"
mkdir -p -- "${work}/public"

export YUIOLINK_HTTPS_STATE
export YUIOLINK_GALLERY="${here}" YUIOLINK_GALLERY_WORK="${work}"
export YUIOLINK_BIND=127.0.0.1:8081 YUIOLINK_BASE_URL=https://localhost:8444/
export YUIOLINK_DB="${work}/gallery.db" YUIOLINK_FILES="${work}/files"
# The gallery says who is visiting; these are the ones who may share files.
export YUIOLINK_ANYONE_MB_DAYS=350
export YUIOLINK_UPLOAD_IPS=192.0.2.0/24 YUIOLINK_TRUSTED_PROXIES='127.0.0.1 ::1'

pids=()
stop() {
    trap - EXIT
    if (( ${#pids[@]} > 0 )); then
        kill "${pids[@]}" 2>/dev/null || true
        wait "${pids[@]}" 2>/dev/null || true
    fi
}
trap stop EXIT
trap 'exit 130' INT TERM

caddy run --config "${here}/Caddyfile" --adapter caddyfile &
pids[0]=$!
"${server}" &
pids[1]=$!
# For the invite pages. Many browsers, since accepting it by hand counts too.
# The server makes the database first, so a new one is waited for.
invite() {
    "${server}" invite create Gallery --devices 100 2>/dev/null |
        grep -Eo '/invite/[A-Za-z0-9_-]+' | head -n 1 > "${work}/public/invite.txt"
}
tries=0
until invite; do
    tries=$(( tries + 1 ))
    if (( tries == 50 )) || ! kill -0 "${pids[1]}" 2>/dev/null; then
        printf 'error: the server did not start, or made no invite\n' >&2
        exit 1
    fi
    sleep 0.2
done
printf 'https://localhost:8444/_gallery/ (Ctrl-C stops it)\n'

# When the server was built, in seconds: GNU stat, else BSD's. In this order, as
# GNU's takes -f to mean the disk, and prints how full that is.
built_at() {
    stat -c %Y -- "${server}" 2>/dev/null || stat -f %m -- "${server}" 2>/dev/null
}
built="$(built_at)"
while sleep 1; do
    kill -0 "${pids[0]}" 2>/dev/null || {
        printf 'error: caddy stopped; is another gallery running?\n' >&2
        exit 1
    }
    # Gone for a moment while cargo puts the next one in place.
    now="$(built_at)" || continue
    if [[ "${now}" != "${built}" ]]; then
        built="${now}"
        printf 'A new build: starting the server again.\n'
        kill "${pids[1]}" 2>/dev/null || true
        wait "${pids[1]}" 2>/dev/null || true
        "${server}" &
        pids[1]=$!
    fi
done
