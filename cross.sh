#!/bin/sh
# Cross-compile from macOS with cargo-zigbuild (`brew install zig cargo-zigbuild`;
# `rustup target add x86_64-unknown-linux-gnu x86_64-pc-windows-gnu`).
# usage: ./cross.sh linux|windows|mac [cargo args]
# (`mac` is a native build with Linux's video player, FFmpeg, in place of AVFoundation: to test it.)
# sqlite is compiled in (`bundled`) since there is no target libsqlite3 to link; libvpx (static)
# and ALSA (cpal) come from distro packages unpacked into a sysroot. Opus builds from source, as
# does FFmpeg (Linux's video player; Windows has Media Foundation).
set -e
cd "$(dirname "$0")"
# MASER_CALLS: the directory of a crate that builds maser with calls, to build in maser's place.
C=${MASER_CALLS:+--manifest-path $MASER_CALLS/Cargo.toml}
SR=target-cross/sysroot-$1; mkdir -p "$SR"
deb() { # deb pool-dir package [head]: newest (or with `head`, oldest) amd64 .deb, unpacked into $SR
  [ -e "$SR/.$2" ] && return
  f=$(curl -s "https://deb.debian.org/debian/pool/main/$1/" | grep -o "href=\"$2_[^\"]*_amd64.deb\"" | sed 's/href="//;s/"//' | sort -V | ${3:-tail} -1)
  curl -s "https://deb.debian.org/debian/pool/main/$1/$f" -o "$SR/pkg.deb"
  (cd "$SR" && ar x pkg.deb && tar xf data.tar.* && rm -f pkg.deb control.tar.* data.tar.* debian-binary) && touch "$SR/.$2"
}
ffmpeg() { # ffmpeg name [configure args]: a static FFmpeg (LGPL) in target-cross/ffmpeg-name, with
  # only what plays an mp4/mov/webm: no encoders, filters, devices or network. Uses nasm if there is one.
  # ponytail: no AV1 (FFmpeg has no software decoder of its own; add libdav1d if AV1 turns up).
  P="$PWD/target-cross/ffmpeg-$1"; export FFMPEG_INCLUDE_DIR="$P/include" FFMPEG_LIBS_DIR="$P/lib" FFMPEG_LINK_MODE=static
  [ -e "$P/lib/libavcodec.a" ] && return
  [ -e target-cross/ffmpeg-src/configure ] || { mkdir -p target-cross/ffmpeg-src; curl -s https://ffmpeg.org/releases/ffmpeg-8.1.3.tar.xz | tar xJ -C target-cross/ffmpeg-src --strip-components 1; }
  mkdir -p "$P/build"; n=$1; shift
  (cd "$P/build" && ../../ffmpeg-src/configure --prefix="$P" --disable-everything --disable-programs --disable-doc --disable-network \
    --disable-autodetect --enable-static --disable-shared --enable-pic --enable-small $(command -v nasm >/dev/null || echo --disable-x86asm) \
    --enable-protocol=file --enable-demuxer=mov,matroska --enable-parser=h264,hevc,vp8,vp9,aac,mpegaudio,opus,vorbis \
    --enable-decoder=h264,hevc,vp8,vp9,aac,mp3,opus,vorbis,pcm_s16le "$@" >/dev/null &&
    # glibc 2.31 still has sysctl() but zig's (newer) headers have dropped <sys/sysctl.h>.
    { [ "$n" = mac ] || sed -i '' 's/HAVE_SYSCTL 1/HAVE_SYSCTL 0/' config.h; } && make -j8 install >/dev/null) || { echo "ffmpeg-$n failed" >&2; exit 1; }
}
case $1 in
mac)
  ffmpeg mac
  shift; exec cargo build --release --target-dir target-cross --features ffmpeg $C "$@" ;;
linux)
  # The oldest ALSA, so its glibc needs are within the 2.31 we target (the newest wants 2.34).
  deb a/alsa-lib libasound2-dev head; deb a/alsa-lib libasound2 head; deb libv/libvpx libvpx-dev
  export PKG_CONFIG_SYSROOT_DIR="$PWD/$SR" PKG_CONFIG_LIBDIR="$PWD/$SR/usr/lib/x86_64-linux-gnu/pkgconfig" PKG_CONFIG_ALLOW_CROSS=1
  export VPX_LIB_DIR="$PWD/$SR/usr/lib/x86_64-linux-gnu" VPX_INCLUDE_DIR="$PWD/$SR/usr/include"
  ffmpeg linux --enable-cross-compile --arch=x86_64 --target-os=linux --cc="zig cc -target x86_64-linux-gnu.2.31" --ar="zig ar" --ranlib="zig ranlib" --strip=true
  set -- "$@" --features ffmpeg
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
cargo zigbuild --release --target "$T" --target-dir target-cross --features bundled-sqlite $C "$@"
printf '%-8s binary %6d KB\n' "$T" $(( $(stat -f%z "$BIN") / 1024 ))
