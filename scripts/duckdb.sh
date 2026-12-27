#!/bin/sh
# Builds the DuckDB that is linked into Sequelizer: DuckDB itself with the
# extensions a lake needs (ducklake, postgres_scanner, sqlite_scanner,
# httpfs, azure, parquet, json, icu), all in one static library, so nothing is
# downloaded or loaded while the app runs.
#
#   scripts/duckdb.sh            build it for this Mac, if it isn't there yet
#   scripts/duckdb.sh --again    build it again
#
# It ends in target/duckdb/<architecture>/libduckdb_static.a, where
# .cargo/config.toml tells the linker to look. Checking and linting need no
# library; only linking the app or its tests does. The first build takes a
# while; the sources stay in target/duckdb/src, so another is quicker.
#
# Every source is pinned to the commit DuckDB's own release was built with
# (its .github/config/extensions). Only DuckDB's C API stays visible: SQLite
# is in sqlite_scanner and in rusqlite too, and the two must not meet.
set -eu

duckdb_tag=v2.0.1
duckdb_commit=8d78114e90a53823803660bf821f6073ac87da8c
ducklake=08089b16dc8a18ce04abb6efd87e25cb4d64803a
postgres=8b9d0bbe8de4c57fb90d9e2530f9ce39f8c4baf3
httpfs=f71cfdb4bff85b9e15b1f3b842d9aa395aff0167
sqlite=ce0987fda4f6393231c6783ee32f72ab873a6d3e
azure=bf93a0af8f28fff67c0084c438d20124fd810948
vcpkg=cd61e1e26a038e82d6550a3ebbe0fbbfe7da78e3
# Raised when what is built changes and the commits do not.
revision=3
stamp="$duckdb_commit $ducklake $revision"
extensions="core_functions parquet json icu httpfs azure postgres_scanner sqlite_scanner ducklake"

root="$(cd "$(dirname "$0")/.." && pwd)"
arch="${SEQUELIZER_DUCKDB_ARCH:-$(uname -m)}"
out="$root/target/duckdb/$arch"
src="${SEQUELIZER_DUCKDB_SRC:-$root/target/duckdb/src}"
case "$arch" in
    arm64) triplet=arm64-osx-sequelizer; vcpkg_arch=arm64 ;;
    x86_64) triplet=x64-osx-sequelizer; vcpkg_arch=x64 ;;
    *) echo "no build for $arch yet" >&2; exit 1 ;;
esac

if [ -f "$out/libduckdb_static.a" ] && [ "$(cat "$out/version" 2>/dev/null)" = "$stamp" ] && [ "${1:-}" != "--again" ]; then
    echo "$out/libduckdb_static.a is there already"
    exit 0
fi
for tool in cmake ninja git python3; do
    command -v "$tool" >/dev/null || { echo "$tool is needed: brew install $tool" >&2; exit 1; }
done
# Apple's compiler, whatever else is on the path: the app is linked with it.
CC=/usr/bin/cc
CXX=/usr/bin/c++
export CC CXX

# name, repository, commit
fetch() {
    [ -d "$src/$1/.git" ] || { git init -q "$src/$1"; git -C "$src/$1" remote add origin "https://github.com/$2"; }
    [ "$(git -C "$src/$1" rev-parse -q --verify HEAD 2>/dev/null)" = "$3" ] && return 0
    git -C "$src/$1" fetch -q --depth 1 origin "$3"
    git -C "$src/$1" -c advice.detachedHead=false checkout -q -f FETCH_HEAD
}
mkdir -p "$src" "$out"
fetch duckdb duckdb/duckdb "$duckdb_commit"
fetch ducklake duckdb/ducklake "$ducklake"
fetch postgres duckdb/duckdb-postgres "$postgres"
fetch httpfs duckdb/duckdb-httpfs "$httpfs"
fetch sqlite duckdb/duckdb-sqlite "$sqlite"
fetch azure duckdb/duckdb-azure "$azure"
fetch vcpkg microsoft/vcpkg "$vcpkg"
for name in postgres sqlite; do git -C "$src/$name" submodule update -q --init --depth 1 database-connector; done
# The fixes DuckDB's release puts on DuckLake, put on a clean copy as its
# own script does: `patch` finds the place where `git apply` gives up. One
# that doesn't go on ends the build: without them an ordered insert fails.
git -C "$src/ducklake" checkout -q -f HEAD
git -C "$src/ducklake" clean -q -fd
for patch in "$src"/duckdb/.github/patches/extensions/ducklake/*.patch; do
    (cd "$src/ducklake" && patch -s -p1 --forward -i "$patch") || { echo "$(basename "$patch") was not applied" >&2; exit 1; }
done

# OpenSSL, curl, libpq, roaring and what reaches Azure, static, for the macOS the app supports.
mkdir -p "$src/triplets"
cat > "$src/triplets/$triplet.cmake" <<EOF
set(VCPKG_TARGET_ARCHITECTURE $vcpkg_arch)
set(VCPKG_CRT_LINKAGE dynamic)
set(VCPKG_LIBRARY_LINKAGE static)
set(VCPKG_CMAKE_SYSTEM_NAME Darwin)
set(VCPKG_OSX_ARCHITECTURES $arch)
set(VCPKG_OSX_DEPLOYMENT_TARGET 11.0)
set(VCPKG_BUILD_TYPE release)
EOF
[ -x "$src/vcpkg/vcpkg" ] || "$src/vcpkg/bootstrap-vcpkg.sh" -disableMetrics
"$src/vcpkg/vcpkg" install --disable-metrics --triplet "$triplet" \
    --overlay-triplets="$src/triplets" --overlay-ports="$src/postgres/vcpkg_ports" \
    --overlay-ports="$src/azure/vcpkg_ports" \
    --x-install-root="$src/installed" 'curl[core,ssl]' openssl roaring libpq \
    azure-identity-cpp azure-storage-blobs-cpp azure-storage-files-datalake-cpp
libs="$src/installed/$triplet"

cat > "$src/sequelizer.cmake" <<EOF
duckdb_extension_load(httpfs SOURCE_DIR "$src/httpfs" EXTENSION_VERSION "$httpfs")
duckdb_extension_load(azure SOURCE_DIR "$src/azure" EXTENSION_VERSION "$azure")
duckdb_extension_load(postgres_scanner SOURCE_DIR "$src/postgres" EXTENSION_VERSION "$postgres")
duckdb_extension_load(sqlite_scanner SOURCE_DIR "$src/sqlite" EXTENSION_VERSION "$sqlite")
duckdb_extension_load(ducklake SOURCE_DIR "$src/ducklake" EXTENSION_VERSION "$ducklake")
EOF
build="$src/build-$arch"
cmake -S "$src/duckdb" -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_OSX_ARCHITECTURES="$arch" -DCMAKE_OSX_DEPLOYMENT_TARGET=11.0 \
    -DCMAKE_PREFIX_PATH="$libs" -DOPENSSL_ROOT_DIR="$libs" -DOPENSSL_USE_STATIC_LIBS=TRUE \
    -DDUCKDB_EXTENSION_CONFIGS="$src/sequelizer.cmake" -DOVERRIDE_GIT_DESCRIBE="$duckdb_tag" \
    -DBUILD_SHELL=FALSE -DBUILD_UNITTESTS=FALSE -DENABLE_SANITIZER=FALSE -DENABLE_UBSAN=FALSE
targets=duckdb_static
for name in $extensions; do targets="$targets ${name}_extension"; done
# shellcheck disable=SC2086 # the targets are words
ninja -C "$build" $targets

# Which extensions are in, and registering them before main.
# shellcheck disable=SC2086
python3 -I "$src/duckdb/scripts/generate_static_extension_loader.py" --output "$build/loader.c" $extensions
"$CC" -c -O2 -arch "$arch" -mmacosx-version-min=11.0 -I "$src/duckdb/src/include" "$build/loader.c" -o "$build/loader.o"
"$CXX" -c -O2 -std=c++17 -arch "$arch" -mmacosx-version-min=11.0 -I "$src/duckdb/src/include" \
    "$src/duckdb/extension/loader/static_extension_autoregister.cpp" -o "$build/autoregister.o"
sdk="$(xcrun --sdk macosx --show-sdk-version)"
# Joined first: the one calls a function the other hides, and Xcode 26's
# linker stops at a hidden name that the list below would export.
xcrun ld -r -arch "$arch" -platform_version macos 11.0 "$sdk" \
    -o "$build/registers.o" "$build/loader.o" "$build/autoregister.o"

# One object, with DuckDB's C API visible and nothing else.
echo '_duckdb_*' > "$build/exported"
find "$build" "$libs/lib" -name '*.a' ! -name 'libduckdb_static.a' ! -name 'libecpg*' ! -name 'libpgtypes*' > "$build/archives"
xcrun ld -r -arch "$arch" -platform_version macos 11.0 "$sdk" \
    -exported_symbols_list "$build/exported" -o "$build/duckdb.o" "$build/registers.o" \
    -force_load "$(find "$build" -name libduckdb_static.a)" -filelist "$build/archives"
rm -f "$out/libduckdb_static.a"
python3 -I "$root/scripts/duckdb_paths.py" "$build/duckdb.o"
xcrun libtool -static -o "$out/libduckdb_static.a" "$build/duckdb.o"
cp "$src/duckdb/src/include/duckdb.h" "$out/"
echo "$stamp" > "$out/version"
# Cargo keeps a copy of the library in libduckdb-sys's own; without this the
# next build would link the old one.
(cd "$root" && cargo clean -q -p libduckdb-sys && cargo clean -q --release -p libduckdb-sys)
echo "$out/libduckdb_static.a: $(($(stat -f %z "$out/libduckdb_static.a") / 1048576)) MB"
