#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 2 ]]; then
  printf 'Usage: %s VERSION OUTPUT.deb\n' "$0" >&2
  exit 2
fi
version=$1
output=$2
if [[ ! $version =~ ^[0-9][0-9A-Za-z.+~:-]*$ ]]; then
  printf 'Invalid Debian package version\n' >&2
  exit 2
fi
command -v dpkg-deb >/dev/null
command -v dpkg-shlibdeps >/dev/null
command -v dpkg >/dev/null
root=$(cd "$(dirname "$0")/../.." && pwd)
for file in "$root/target/release/loveme" "$root/target/release/lovemed"; do
  [[ -x $file ]] || { printf 'Build release binaries first: cargo build --release --locked -p loveme -p lovemed\n' >&2; exit 1; }
done
case $output in /*) ;; *) output="$PWD/$output" ;; esac
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
install -d "$stage/DEBIAN" "$stage/debian" "$stage/usr/bin" "$stage/usr/lib/systemd/user" "$stage/usr/share/doc/loveme"
install -m755 "$root/target/release/loveme" "$stage/usr/bin/loveme"
install -m755 "$root/target/release/lovemed" "$stage/usr/bin/lovemed"
install -m644 "$root/packaging/systemd/lovemed.service" "$stage/usr/lib/systemd/user/lovemed.service"
install -m644 "$root/LICENSE" "$stage/usr/share/doc/loveme/copyright"
architecture=$(dpkg --print-architecture)
# dpkg-shlibdeps needs a minimal control file for dependency analysis.
cat > "$stage/debian/control" <<'CONTROL'
Source: loveme
Section: utils
Priority: optional
Maintainer: loveme contributors

Package: loveme
Architecture: any
Depends: ${shlibs:Depends}
Description: Terminal companion and user daemon
CONTROL
cat > "$stage/DEBIAN/control" <<CONTROL
Package: loveme
Version: $version
Architecture: $architecture
Maintainer: loveme contributors
Description: Terminal companion and user daemon
CONTROL
shlibs=$(cd "$stage" && dpkg-shlibdeps -O usr/bin/loveme usr/bin/lovemed)
rm -r "$stage/debian"
while IFS= read -r line; do
  if [[ $line == shlibs:Depends=?* ]]; then
    printf 'Depends: %s\n' "${line#shlibs:Depends=}" >> "$stage/DEBIAN/control"
  fi
done <<< "$shlibs"
printf 'Recommends: libnotify-bin\n' >> "$stage/DEBIAN/control"
dpkg-deb --build --root-owner-group "$stage" "$output"
