#!/bin/sh
# The desktop build's translation engine (the `bergamot` feature; build.rs runs this): Mozilla's
# Bergamot (bergamot-translator, with Marian inside) and our C face for it (src/bergamot.cpp), as
# the one static library target/bergamot/libbergamot.a. Needs cmake and a C++ compiler; takes a
# few minutes, once.
# ponytail: built for the machine it runs on, and only tried on an arm64 Mac (Ruy and Accelerate
# do the sums there). x86 wants a BUILD_ARCH that the oldest CPU we mean to run on has, and
# cross.sh's targets a zig toolchain file.
set -e
cd "$(dirname "$0")"
D=$PWD/target/bergamot; S=$D/src; OUT=$D/libbergamot.a
[ "$OUT" -nt src/bergamot.cpp ] && [ "$OUT" -nt bergamot.sh ] && exit 0
M=$S/3rd_party/marian-dev
if [ ! -e "$S/.cloned" ]; then
  rm -rf "$S"; mkdir -p "$D"
  git clone -q https://github.com/browsermt/bergamot-translator "$S"
  git -C "$S" checkout -q 9271618ebbdc5d21ac4dc4df9e72beb7ce644774
  git -C "$S" submodule -q update --init 3rd_party/marian-dev 3rd_party/ssplit-cpp
  git -C "$M" submodule -q update --init --recursive src/3rd_party/sentencepiece src/3rd_party/ruy src/3rd_party/intgemm src/3rd_party/simd_utils
  touch "$S/.cloned"
fi
# What today's compilers and SDKs no longer let by: warnings as errors, a stub of fdopen over
# the SDK's own, and a constexpr of a value its enum has no room for.
perl -pi -e 's/-Wall; -Werror;/-Wall;/' "$M/CMakeLists.txt"
perl -pi -e 's/^#\s*define fdopen\(fd,mode\) NULL.*//' "$M/src/3rd_party/zlib/zutil.h"
perl -pi -e 's/constexpr (unicode_script::ScriptType kAnyType)/const $1/' "$M/src/3rd_party/sentencepiece/src/trainer_interface.cc"
# Our C face is built as part of the library, with its flags.
grep -q maser.cpp "$S/src/translator/CMakeLists.txt" ||
  perl -pi -e 's/^(\s*)xh_scanner\.cpp/$1xh_scanner.cpp\n$1maser.cpp/' "$S/src/translator/CMakeLists.txt"
# Nothing here trains a vocabulary: without Marian's one call of it, SentencePiece's trainer
# (and its megabyte of tables) is left out by the linker.
perl -pi -e 's/const auto status = sentencepiece::SentencePieceTrainer::Train\(command.str\(\)\);/ABORT("no SentencePiece trainer in this build"); sentencepiece::util::Status status;/' "$M/src/data/sentencepiece_vocab.cpp"
cp src/bergamot.cpp "$S/src/translator/maser.cpp"
case $(uname -m) in arm64|aarch64) ARCH=-DBUILD_ARCH=armv8-a ;; esac
# (The policy floor is for CMake 4, which refuses what these projects say they were written for;
# in the environment too, for the one that is built as a project of its own.)
export CMAKE_POLICY_VERSION_MINIMUM=3.5
cmake -S "$S" -B "$D/build" -DCMAKE_BUILD_TYPE=Release -DCMAKE_POLICY_VERSION_MINIMUM=3.5 $ARCH \
  -DUSE_MKL=OFF -DUSE_FBGEMM=OFF -DCOMPILE_TESTS=OFF -DUSE_STATIC_LIBS=ON -DSSPLIT_USE_INTERNAL_PCRE2=ON \
  -DGIT_SUBMODULE=OFF -DUSE_DOXYGEN=OFF -DCOMPILE_LIBRARY_ONLY=ON >"$D/log" 2>&1 &&
  cmake --build "$D/build" --target bergamot-translator -j8 >>"$D/log" 2>&1 || { tail -30 "$D/log" >&2; exit 1; }
# Every library that made (PCRE2's are there twice: once where they were built), as one.
LIBS=$(find "$D/build" -name '*.a' ! -path '*/pcre2/*')
rm -f "$OUT"
if [ "$(uname)" = Darwin ]; then libtool -static -o "$OUT" $LIBS 2>/dev/null
else { echo "create $OUT"; for l in $LIBS; do echo "addlib $l"; done; echo save; echo end; } | ar -M; fi
