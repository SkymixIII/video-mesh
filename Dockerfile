# Image tout-en-un, ligne de commande seulement : COLMAP + OpenMVS + ffmpeg + video-mesh (CPU).
# Construction : docker build -t videomesh .
# Utilisation  : docker run --rm -v "$PWD:/data" videomesh /data/mes_photos -o /data/resultat
# NB : _FORTIFY_SOURCE est désactivé car Ubuntu 24.04 l'active par défaut et
# OpenMVS 2.3 plante alors dans DensifyPointCloud (snprintf dans formatTime).
FROM ubuntu:24.04 AS build
ARG OPENMVS_VERSION=v2.3.0
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates git cmake build-essential libeigen3-dev libboost-all-dev libopencv-dev \
      libcgal-dev libjpeg-dev libpng-dev libtiff-dev libglu1-mesa-dev libnanoflann-dev \
      nlohmann-json3-dev libzstd-dev \
 && rm -rf /var/lib/apt/lists/*
RUN git clone --depth 1 https://github.com/cdcseacave/VCG.git /src/vcglib \
 && git clone --depth 1 --branch ${OPENMVS_VERSION} https://github.com/cdcseacave/openMVS.git /src/openMVS \
 && cmake -S /src/openMVS -B /src/build -DCMAKE_BUILD_TYPE=Release -DVCG_ROOT=/src/vcglib \
      -DOpenMVS_USE_CUDA=OFF -DOpenMVS_USE_PYTHON=OFF -DOpenMVS_BUILD_VIEWER=OFF -DCMAKE_INSTALL_PREFIX=/opt/openmvs \
      -DCMAKE_CXX_FLAGS="-U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=0" \
 && cmake --build /src/build -j"$(nproc)" && cmake --install /src/build

FROM rust:1-bookworm AS app
COPY . /app
RUN cd /app && cargo build --release --no-default-features

FROM ubuntu:24.04
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
      colmap ffmpeg \
      libboost-iostreams1.83.0 libboost-program-options1.83.0 libboost-serialization1.83.0 \
      libopencv-core406t64 libopencv-imgproc406t64 libopencv-imgcodecs406t64 libopencv-calib3d406t64 libtbb12 \
      libgomp1 libjpeg8 libpng16-16t64 libtiff6 libzstd1 \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /opt/openmvs /opt/openmvs
ENV VIDEOMESH_OPENMVS_DIR=/opt/openmvs/bin/OpenMVS
COPY --from=app /app/target/release/video-mesh /usr/local/bin/video-mesh
WORKDIR /data
ENTRYPOINT ["video-mesh"]
