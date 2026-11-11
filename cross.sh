#!/bin/sh
# Cross-compile from macOS with cargo-zigbuild (`brew install zig cargo-zigbuild`;
# `rustup target add x86_64-unknown-linux-gnu x86_64-pc-windows-gnu`).
# usage: ./cross.sh linux|windows [cargo args]
# sqlite is compiled in (`bundled`) since there is no target libsqlite3 to link; libvpx (static)
# and ALSA (cpal) come from distro packages unpacked into a sysroot. Opus builds from source.
set -e
cd "$(dirname "$0")"
SR=target-cross/sysroot-$1; mkdir -p "$SR"
deb() { # deb pool-dir package [head]: newest (or with `head`, oldest) amd64 .deb, unpacked into $SR
  [ -e "$SR/.$2" ] && return
  f=$(curl -s "https://deb.debian.org/debian/pool/main/$1/" | grep -o "href=\"$2_[^\"]*_amd64.deb\"" | sed 's/href="//;s/"//' | sort -V | ${3:-tail} -1)
  curl -s "https://deb.debian.org/debian/pool/main/$1/$f" -o "$SR/pkg.deb"
  (cd "$SR" && ar x pkg.deb && tar xf data.tar.* && rm -f pkg.deb control.tar.* data.tar.* debian-binary) && touch "$SR/.$2"
}
case $1 in
linux)
  # The oldest ALSA, so its glibc needs are within the 2.31 we target (the newest wants 2.34).
  deb a/alsa-lib libasound2-dev head; deb a/alsa-lib libasound2 head; deb libv/libvpx libvpx-dev
  export PKG_CONFIG_SYSROOT_DIR="$PWD/$SR" PKG_CONFIG_LIBDIR="$PWD/$SR/usr/lib/x86_64-linux-gnu/pkgconfig" PKG_CONFIG_ALLOW_CROSS=1
  export VPX_LIB_DIR="$PWD/$SR/usr/lib/x86_64-linux-gnu" VPX_INCLUDE_DIR="$PWD/$SR/usr/include"
  T=x86_64-unknown-linux-gnu.2.31; BIN=target-cross/x86_64-unknown-linux-gnu/release/maser ;;
windows)
  [ -e "$SR/ucrt64/lib/libvpx.a" ] || { f=$(curl -s https://repo.msys2.org/mingw/ucrt64/ | grep -o 'mingw-w64-ucrt-x86_64-libvpx-[0-9][^"<> ]*\.zst' | sort -uV | tail -1)
    curl -s "https://repo.msys2.org/mingw/ucrt64/$f" | tar --zstd -xf - -C "$SR"; }
  export VPX_LIB_DIR="$PWD/$SR/ucrt64/lib" VPX_INCLUDE_DIR="$PWD/$SR/ucrt64/include"
  T=x86_64-pc-windows-gnu; BIN=target-cross/x86_64-pc-windows-gnu/release/maser.exe ;;
*) echo "usage: $0 linux|windows" >&2; exit 2 ;;
esac
shift
# The packaged libvpx (both are 1.17.0, as is the macOS archive .cargo/config.toml names).
export VPX_VERSION=$(sed -n 's/^Version: //p' "$VPX_LIB_DIR/pkgconfig/vpx.pc") VPX_STATIC=1
cargo zigbuild --release --target "$T" --target-dir target-cross --features matrix-sdk-sqlite/bundled "$@"
printf '%-8s binary %6d KB\n' "$T" $(( $(stat -f%z "$BIN") / 1024 ))
