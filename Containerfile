# Image OCI publiée sur ghcr.io/elgabo86/retroplayer (tag latest + digest) :
# contient le binaire RetroPlayer et libretrozxtune.so. Gablue la copie par
# COPY --from, sans rien compiler (ni Rust, ni zxtune) dans ses 5 variantes.

ARG FEDORA_VERSION=45
ARG SOURCE_IMAGE=kinoite

# Étape intermédiaire : libretrozxtune.so (zxtune épinglé + shim C).
# Le .so est déposé dans /out ; la chaîne C++ reste hors de l'image publiée.
FROM quay.io/fedora-ostree-desktops/${SOURCE_IMAGE}:${FEDORA_VERSION} AS zxtune-build
COPY zxtune-lib /w/shim
COPY scripts/build-zxtune-lib /build-zxtune-lib
RUN --mount=type=cache,dst=/var/cache \
    --mount=type=cache,dst=/var/log \
    /build-zxtune-lib

# Étape intermédiaire : binaire retroplayer (Rust, egui, Wayland natif).
# `assets/` est copié (icône embarquée par include_bytes!) ; ALSA -devel est
# installé par le script.
FROM quay.io/fedora-ostree-desktops/${SOURCE_IMAGE}:${FEDORA_VERSION} AS retroplayer-build
ENV CARGO_HOME=/cargo
COPY Cargo.toml Cargo.lock /build/
COPY crates /build/crates
COPY assets /build/assets
COPY scripts/build-retroplayer /build-retroplayer
RUN --mount=type=cache,dst=/var/cache \
    --mount=type=cache,dst=/var/log \
    --mount=type=cache,dst=/cargo \
    --mount=type=cache,dst=/build/target \
    /build-retroplayer

# Image finale minimale : seuls les deux artefacts sont copiés dans Gablue.
FROM scratch
LABEL org.opencontainers.image.source="https://github.com/elgabo86/retroplayer"
LABEL org.opencontainers.image.title="retroplayer"
LABEL org.opencontainers.image.description="RetroPlayer (binaire Rust + libretrozxtune.so)"
COPY --from=retroplayer-build /out/retroplayer /usr/bin/retroplayer
COPY --from=zxtune-build /out/libretrozxtune.so /usr/lib64/libretrozxtune.so
