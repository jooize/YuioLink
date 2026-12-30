#!/usr/bin/env bash
# Write server/static/photo.js, which reads a photo's caption and place in the
# browser, and server/assets/photo/LICENSE.txt, the licenses of what is in it.
# default.nix beside this pins the sources by hash and flake.lock pins esbuild,
# so the same commit gives the same bytes. Run it after changing any of them.
# Needs nix.
#
# usage: tools/photo-reader/build.bash [--check]
#
#   --check  compare with the committed files instead of writing them; exit 1
#            if one is stale
set -euo pipefail
IFS=$'\n\t'
shopt -s nullglob

usage() {
    sed -n '8,11p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

check=0
case "${1-}" in
    "") ;;
    --check) check=1 ;;
    -h | --help) usage; exit 0 ;;
    *) usage >&2; exit 1 ;;
esac

here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd -- "${here}/../.." && pwd)"

if ! command -v nix >/dev/null 2>&1; then
    echo "nix is not on PATH; it builds this from pinned sources" >&2
    exit 1
fi

built="$(nix build --no-link --print-out-paths "${repo}#photo-reader")"

stale=0
for pair in photo.js:server/static/photo.js LICENSE.txt:server/assets/photo/LICENSE.txt; do
    from="${built}/${pair%%:*}"
    to="${pair#*:}"
    if ((check)); then
        if ! cmp -s -- "${from}" "${repo}/${to}"; then
            echo "${to} is stale; run tools/photo-reader/build.bash" >&2
            stale=1
        fi
        continue
    fi
    mkdir -p -- "$(dirname -- "${repo}/${to}")"
    install -m 644 -- "${from}" "${repo}/${to}"
    echo "wrote ${to} ($(wc -c <"${repo}/${to}" | tr -d ' ') bytes)"
done
exit "${stale}"
