#!/usr/bin/env bash
# Makes Iris's .deb out of what `byard bundle crates/iris --layout linux`
# writes, with the programs it looks for beside itself.
#
#   ci/deb.sh PREFIX VERSION OUT.deb PROGRAM...
#
# PREFIX is that tree, whose `bin` and `share` go under `/usr`. The package is
# put together with `tar`, `xz` and `ar`, so it can be made on any Linux. The C
# library it asks for is the newest its programs name.
set -euo pipefail

prefix=$1 version=$2 out=$(realpath -m "$3")
shift 3

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
root=$work/root
mkdir -p "$root/usr/share/doc/byard-iris" "$work/control"
cp -r "$prefix/bin" "$prefix/share" "$root/usr/"
install -m 755 "$@" "$root/usr/bin/"
cat LICENSE-MIT LICENSE-APACHE > "$root/usr/share/doc/byard-iris/copyright"
find "$root" -type d -exec chmod 755 {} +
find "$root" -type f -not -path '*/bin/*' -exec chmod 644 {} +

glibc=$(objdump -T "$root"/usr/bin/* | grep -oE 'GLIBC_[0-9.]+' | sort -uV | tail -n 1)

# A `-` in a version orders after its release and a `~` before it.
cat > "$work/control/control" <<CONTROL
Package: byard-iris
Version: $(tr - "~" <<< "$version")
Architecture: amd64
Maintainer: Byard contributors <noreply@byard.dev>
Installed-Size: $(du -sk "$root" | cut -f 1)
Depends: libc6 (>= ${glibc#GLIBC_}), libgcc-s1, libxkbcommon0, libwayland-client0, libwayland-egl1, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon-x11-0, libegl1, libdbus-1-3
Recommends: libvulkan1, mesa-vulkan-drivers | vulkan-driver, xdg-desktop-portal
Section: devel
Priority: optional
Homepage: https://byard.dev
Description: Byard's design and inspection tool
 Iris opens a Byard project, draws its views while they are written and
 inspects the app while it runs. The byard command and the byld language
 server come with it.
CONTROL
(cd "$root" && find usr -type f -exec md5sum {} +) > "$work/control/md5sums"

pack() { tar -C "$1" --owner=0 --group=0 --numeric-owner --sort=name --format=gnu -cJf "$2" .; }
pack "$work/control" "$work/control.tar.xz"
pack "$root" "$work/data.tar.xz"
echo 2.0 > "$work/debian-binary"
rm -f "$out"
(cd "$work" && ar qcSD "$out" debian-binary control.tar.xz data.tar.xz)
