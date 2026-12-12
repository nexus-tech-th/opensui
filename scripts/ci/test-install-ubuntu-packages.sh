#!/usr/bin/env bash
# Exercise both hosted runner layouts with no real sudo or apt-get on PATH.
set -euo pipefail

tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
export TMPDIR=$tmp
sed "s|/etc/apt/|\$TMPDIR/|g" scripts/ci/install-ubuntu-packages.sh > "$tmp/install.sh"
mkdir "$tmp/sources.list.d"
echo 'deb https://vendor.invalid/ubuntu jammy main' > "$tmp/sources.list"
for tool in mktemp rm cat; do
    ln -s "$(command -v "$tool")" "$tmp/$tool"
done
printf '#!/bin/bash\necho jammy\n' > "$tmp/lsb_release"
cat > "$tmp/sudo" <<'EOF'
#!/bin/bash
set -euo pipefail
echo "$*" >> "$TMPDIR/calls"
for arg; do
    if [[ $arg == Dir::Etc::sourcelist=* ]]; then
        echo "${arg#*=}" > "$TMPDIR/path"
        cat "${arg#*=}" > "$TMPDIR/selected"
    fi
done
if [[ " $* " == *" ${FAIL:-none} "* ]]; then exit 100; fi
EOF
chmod +x "$tmp/sudo" "$tmp/lsb_release"

check_install() {
    : > "$tmp/calls"
    PATH=$tmp /bin/bash "$tmp/install.sh" bubblewrap libxdo-dev
    sources=$(<"$tmp/path")
    local options="-o Dir::Etc::sourcelist=$sources -o Dir::Etc::sourceparts=-"
    diff -u - "$tmp/calls" <<EOF
apt-get $options update
env DEBIAN_FRONTEND=noninteractive apt-get $options install -y --no-install-recommends -- bubblewrap libxdo-dev
EOF
}

echo 'Suites: noble' > "$tmp/sources.list.d/ubuntu.sources"
check_install
[[ $sources == "$tmp/sources.list.d/ubuntu.sources" ]]
rm "$tmp/sources.list.d/ubuntu.sources"
check_install
[[ ! -e $sources ]]
diff -u - "$tmp/selected" <<'EOF'
deb [signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg] https://archive.ubuntu.com/ubuntu jammy main restricted universe multiverse
deb [signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg] https://archive.ubuntu.com/ubuntu jammy-updates main restricted universe multiverse
deb [signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg] https://security.ubuntu.com/ubuntu jammy-security main restricted universe multiverse
EOF

for phase in update install; do
    : > "$tmp/calls"
    status=0
    FAIL=$phase PATH=$tmp /bin/bash "$tmp/install.sh" skopeo || status=$?
    [[ $status == 100 && ! -e $(<"$tmp/path") ]]
    [[ $phase != update ]] || [[ $(wc -l < "$tmp/calls") == 1 ]]
done
