#!/usr/bin/env bash
# Build the native CB1 inference runtime from the engine's exact source lock.
set -euo pipefail
cd "$1"
cache="$2"
read -r hash url < <(python3 - <<'PY'
import json
a=json.load(open("CB1/config/hdr10-ai-dependencies.json"))["lightgbm"]["source_archive"]
print(a["sha256"], a["url"])
PY
)
file="$cache/$hash.tgz"
if [[ ! -f $file ]]; then
    curl -fL --retry 2 --proto '=https' "$url" -o "$file.part"
    echo "$hash  $file.part" | sha256sum -c -
    mv "$file.part" "$file"
fi
echo "$hash  $file" | sha256sum -c -
mkdir -p lightgbm
tar -xf "$file" --strip-components=1 -C lightgbm
cmake -S lightgbm -B lightgbm-build -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX="$PWD" -DBUILD_CLI=OFF -DUSE_OPENMP=OFF \
    -DUSE_GPU=OFF -DUSE_CUDA=OFF -DUSE_MPI=OFF -DINSTALL_HEADERS=ON
cmake --build lightgbm-build -j"${JOBS:-6}"
cmake --install lightgbm-build
