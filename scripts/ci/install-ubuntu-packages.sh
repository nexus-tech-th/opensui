#!/usr/bin/env bash
set -euo pipefail

# Hosted 24.04 images keep Ubuntu mirrors and their signing key in
# ubuntu.sources, with third-party feeds in separate files.
sources=/etc/apt/sources.list.d/ubuntu.sources
if [[ ! -s $sources ]]; then
    # Older images (notably the 22.04 desktop builder) can have a mixed
    # sources.list. Use only the official archives for our amd64 runners.
    suite=$(lsb_release -sc)
    case $suite in
        jammy|noble) ;;
        *) echo "Unsupported Ubuntu suite: $suite" >&2; exit 1 ;;
    esac
    sources=$(mktemp --suffix=.list)
    trap 'rm -f -- "$sources"' EXIT
    printf 'deb [signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg] https://%s.ubuntu.com/ubuntu %s main restricted universe multiverse\n' \
        archive "$suite" \
        archive "$suite-updates" \
        security "$suite-security" > "$sources"
fi

options=(-o "Dir::Etc::sourcelist=$sources" -o Dir::Etc::sourceparts=-)
sudo apt-get "${options[@]}" update
sudo env DEBIAN_FRONTEND=noninteractive apt-get "${options[@]}" install -y --no-install-recommends -- "$@"
