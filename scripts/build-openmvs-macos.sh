#!/usr/bin/env bash
# Compile OpenMVS 2.3.0 sous macOS (Apple Silicon ou Intel) avec Homebrew.
#
#   bash scripts/build-openmvs-macos.sh
#
# Homebrew fournit désormais OpenCV 5 et Eigen 5, que OpenMVS 2.3 ne gère pas :
# on utilise donc opencv@4 et eigen@3. On corrige aussi une ligne refusée par la
# bibliothèque C++ récente d'Apple (shared_ptr::unique supprimé en C++20).
#
# Variables facultatives :
#   OPENMVS_SRC     dossier des sources   (défaut : ~/src/openMVS-v2.3.0)
#   OPENMVS_PREFIX  dossier d'installation (défaut : ~/.local/openmvs)
set -euo pipefail

SRC="${OPENMVS_SRC:-$HOME/src/openMVS-v2.3.0}"
VCG="${VCG_SRC:-$HOME/src/vcglib}"
PREFIX="${OPENMVS_PREFIX:-$HOME/.local/openmvs}"
JOBS="$(sysctl -n hw.ncpu 2>/dev/null || echo 4)"

command -v brew >/dev/null || { echo "Homebrew est requis : https://brew.sh"; exit 1; }

echo "==> Dépendances Homebrew"
brew install cmake eigen@3 opencv@4 boost cgal nanoflann nlohmann-json zstd jpeg-turbo libpng libtiff libomp glew

echo "==> Sources"
[ -d "$VCG/.git" ] || git clone --depth 1 https://github.com/cdcseacave/VCG.git "$VCG"
[ -d "$SRC/.git" ] || git clone --depth 1 --branch v2.3.0 https://github.com/cdcseacave/openMVS.git "$SRC"

# shared_ptr::unique() n'existe plus en C++20 avec la libc++ d'Apple.
sed -i '' 's/!store_\.unique()/store_.use_count() != 1/' "$SRC/libs/Common/FastDelegateCPP11.h"

EIGEN="$(brew --prefix eigen@3)"
OPENCV="$(brew --prefix opencv@4)"
OMP="$(brew --prefix libomp)"

echo "==> Configuration"
rm -rf "$SRC/make"
cmake -S "$SRC" -B "$SRC/make" \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_INSTALL_PREFIX="$PREFIX" \
  -DCMAKE_PREFIX_PATH="$OPENCV;$EIGEN;$OMP" \
  -DOpenCV_DIR="$OPENCV/lib/cmake/opencv4" \
  -DEIGEN3_INCLUDE_DIR="$EIGEN/include/eigen3" \
  -DOpenMP_ROOT="$OMP" \
  -DCMAKE_C_FLAGS="-I$OMP/include" -DCMAKE_CXX_FLAGS="-I$OMP/include -Wno-error=missing-template-arg-list-after-template-kw" \
  -DCMAKE_EXE_LINKER_FLAGS="-L$OMP/lib" -DCMAKE_SHARED_LINKER_FLAGS="-L$OMP/lib" \
  -DVCG_ROOT="$VCG" \
  -DOpenMVS_USE_CUDA=OFF -DOpenMVS_USE_PYTHON=OFF -DOpenMVS_BUILD_VIEWER=OFF \
  -DCMAKE_POLICY_VERSION_MINIMUM=3.5

echo "==> Compilation ($JOBS cœurs)"
cmake --build "$SRC/make" -j"$JOBS"
cmake --install "$SRC/make"

BIN="$PREFIX/bin/OpenMVS"
[ -x "$BIN/TextureMesh" ] || BIN="$PREFIX/bin"
"$BIN/TextureMesh" --help >/dev/null 2>&1 || true
echo
echo "OpenMVS est installé dans : $BIN"
echo "Ajoute cette ligne à ~/.zshrc puis ouvre un nouveau terminal :"
echo "  export VIDEOMESH_OPENMVS_DIR=\"$BIN\""
