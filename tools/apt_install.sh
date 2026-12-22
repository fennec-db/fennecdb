#!/bin/sh
# Ubuntu's packages on a GitHub runner, for a workflow's step that needs some
# (docs/design/integrations.md#a-runners-packages):
#
#   sh tools/apt_install.sh [OPTION OF APT-GET INSTALL ...] PACKAGE ...
#
# The packages the image's own lists name are fetched from the mirror they
# name, on an x86-64 runner one beside it and fast (azure.archive.ubuntu.com,
# us-west-2.ec2.archive.ubuntu.com); where a package is gone from there (the
# image is weeks older than the archive), the lists are fetched again. All of
# that has APT_PATIENCE seconds, 120: a mirror that does not answer apt gives
# up on by itself, one that answers with a few KB a second it waits for as
# long as it takes, and a step ran out of its ten minutes so twice on
# 2026-12-22 with a third of its packages still to come. Past it, or where a
# package is still missing, every list of apt's that names such a mirror is
# made to name Ubuntu's own (archive.ubuntu.com, ports.ubuntu.com) and is
# fetched from there, with the rest of the step's time, three times over: what
# came already is kept, a package cut in its middle too. An arm64 runner's
# lists name Ubuntu's own from the start: there is no other to go to, and no
# clock.
#
# Only what fetches is ended by the clock, never what unpacks: apt ended in
# the middle of dpkg's work leaves a package half installed.
#
# APT_INSTALL_ROOT is a folder standing in for / (tools/test_apt_install.py).

set -eu

[ $# -gt 0 ] || { sed -n '2,/^$/s/^# \{0,1\}//p' "$0" >&2; exit 2; }
etc=${APT_INSTALL_ROOT:-}/etc
patience=${APT_PATIENCE:-120}
until=$(($(date +%s) + patience))

# A mirror's name in front of Ubuntu's own, whoever's it is: one not known
# here would never be left.
beside='//[^/[:space:]]+\.((archive|ports)\.ubuntu\.com)'
grep -Eqs "$beside" "$etc"/apt/apt-mirrors.txt "$etc"/apt/sources.list "$etc"/apt/sources.list.d/* || patience=

root() { if [ "$(id -u)" = 0 ]; then "$@"; else sudo "$@"; fi; }

# apt-get with no clock but the step's, and in what is left of the patience
# where there is one.
apt() { root env DEBIAN_FRONTEND=noninteractive apt-get -q "$@"; }
apt_within() {
    [ -n "$patience" ] || { apt "$@"; return; }
    left=$((until - $(date +%s)))
    [ "$left" -gt 0 ] || return 124
    root env DEBIAN_FRONTEND=noninteractive timeout -k 10 "$left" apt-get -q "$@"
}

# The lists again, through the first word given. The image's Microsoft
# repository answers 403 at times (2026-12-14), which fails the whole update,
# and nothing installed here comes from it.
update() {
    root rm -f "$etc"/apt/sources.list.d/microsoft-prod.*
    "$1" update
}

# A mirror the runner's resolver does not answer for is asked of 1.1.1.1 and
# written into /etc/hosts: on 2026-11-11 Azure's (168.63.129.16) timed out on
# every *.ubuntu.com name for hours while it answered for github.com, and apt
# waited on each mirror until the step's time ran out.
resolve() {
    hosts=$(cat "$etc"/apt/apt-mirrors.txt "$etc"/apt/sources.list.d/*.sources 2>/dev/null |
        sed -n 's|^\(URIs: *\)\{0,1\}https\{0,1\}://\([^/ ]*\).*|\2|p' | sort -u)
    for host in $hosts; do
        timeout 5 getent hosts "$host" >/dev/null && continue
        echo "apt_install: $host is not resolved here: 1.1.1.1 is asked"
        for address in $(dig +short +time=3 +tries=2 @1.1.1.1 "$host" A | grep -E '^[0-9.]+$'); do
            echo "$address $host" | root tee -a "$etc/hosts"
        done
    done
}

ubuntus_own() {
    for list in "$etc"/apt/apt-mirrors.txt "$etc"/apt/sources.list "$etc"/apt/sources.list.d/*; do
        grep -Eqs "$beside" "$list" || continue
        now=$(sed -E "s=$beside=//\\1=g" "$list")
        printf '%s\n' "$now" | root tee "$list" >/dev/null
        echo "apt_install: $list names Ubuntu's own mirror now"
    done
}

resolve
if ! apt_within install -y --download-only "$@"; then
    echo "apt_install: not every package came: the lists are fetched again"
    # Whatever the update says: it fails where another repository of the
    # image's does, and passes where the mirror answered nothing.
    if ! { update apt_within; apt_within install -y --download-only "$@"; }; then
        echo "apt_install: the lists' mirror did not give them all${patience:+, in $patience s at most}"
        ubuntus_own
        # No mirror stands behind this one, and a name not answered for or a
        # connection refused for a moment is all apt needs to go without.
        for pause in 0 10 10; do
            sleep "$pause"
            resolve
            update apt || true
            apt install -y "$@" && exit 0
        done
        echo "apt_install: nor did Ubuntu's own, three times over" >&2
        exit 1
    fi
fi
apt install -y "$@"
