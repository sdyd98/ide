#!/bin/sh
set -eu
VERSION=23.1.0
MAJOR=${VERSION%%.*}
HERE=$(cd "$(dirname "$0")" && pwd)
WORK=${CLANGD_PCH_WORK:-$HOME/clangd-pch-build}
DEST=${CLANGD_PCH_DEST:-"$HOME/Library/Application Support/ide/clangd-pch"}
mkdir -p "$WORK"
cd "$WORK"
if [ ! -d src ]; then
  curl -fsSL -o llvm-src.tar.xz "https://github.com/llvm/llvm-project/releases/download/llvmorg-$VERSION/llvm-project-$VERSION.src.tar.xz"
  tar -xf llvm-src.tar.xz
  mv "llvm-project-$VERSION.src" src
  rm -f applied.patch
fi
if ! cmp -s "$HERE/clangd-pch.patch" applied.patch; then
  if [ -f applied.patch ]; then
    (cd src && git apply -R "$WORK/applied.patch")
  fi
  (cd src && git apply "$HERE/clangd-pch.patch")
  cp "$HERE/clangd-pch.patch" applied.patch
fi
cmake -G Ninja -S src/llvm -B build \
  -DCMAKE_BUILD_TYPE=Release \
  "-DLLVM_ENABLE_PROJECTS=clang;clang-tools-extra" \
  "-DLLVM_TARGETS_TO_BUILD=AArch64;X86" \
  -DLLVM_INCLUDE_TESTS=OFF -DLLVM_INCLUDE_BENCHMARKS=OFF -DLLVM_INCLUDE_EXAMPLES=OFF \
  -DCLANG_INCLUDE_TESTS=OFF -DLLVM_ENABLE_ZSTD=OFF -DLLVM_ENABLE_LIBXML2=OFF \
  -DCLANGD_BUILD_XPC=OFF -DLLVM_APPEND_VC_REV=OFF
ninja -C build clangd clang-resource-headers
rm -rf "$DEST"
mkdir -p "$DEST/bin" "$DEST/lib/clang/$MAJOR"
cp build/bin/clangd "$DEST/bin/"
cp -R "build/lib/clang/$MAJOR/include" "$DEST/lib/clang/$MAJOR/"
"$DEST/bin/clangd" --version
