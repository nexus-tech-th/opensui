#!/usr/bin/env bash
set -euo pipefail

# Playwright's system installer updates every APT feed on the runner.
# test-install-chromium-headless-shell.sh checks both lists against the pinned CLI.
suite=$(lsb_release -sc)
case $suite in
    jammy)
        libraries=(
            libasound2 libatk-bridge2.0-0 libatk1.0-0 libatspi2.0-0
            libcups2 libglib2.0-0 libwayland-client0
        )
        ;;
    noble)
        libraries=(
            libasound2t64 libatk-bridge2.0-0t64 libatk1.0-0t64 libatspi2.0-0t64
            libcups2t64 libglib2.0-0t64
        )
        ;;
    *) echo "Unsupported Ubuntu suite: $suite" >&2; exit 1 ;;
esac

libraries+=(
    libcairo2 libdbus-1-3 libdrm2 libgbm1 libnspr4 libnss3 libpango-1.0-0
    libx11-6 libxcb1 libxcomposite1 libxdamage1 libxext6 libxfixes3 libxkbcommon0 libxrandr2
)
tools=(
    xvfb fonts-noto-color-emoji fonts-unifont libfontconfig1 libfreetype6
    xfonts-cyrillic xfonts-scalable fonts-liberation fonts-ipafont-gothic
    fonts-wqy-zenhei fonts-tlwg-loma-otf fonts-freefont-ttf
)

scripts/ci/install-ubuntu-packages.sh "${libraries[@]}" "${tools[@]}"
pnpm --dir apps/web-ui exec playwright-core install chromium-headless-shell
