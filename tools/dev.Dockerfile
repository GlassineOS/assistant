# The build and check image (make docker-check): the pinned Rust image plus the tools
# `make check` needs, the libraries the app draws with, and the GlassineOS UI library
# (libglassine-ui) built from the pinned commit of GlassineOS/ui, and cmake for the engine
# (engine/, C++). CI uses the same steps.
FROM rust:1.99-alpine3.24
RUN apk add --no-cache musl-dev make dbus git python3 build-base pkgconf cmake samurai linux-headers \
        cairo-dev pango-dev librsvg-dev glib-dev fontconfig-dev wayland-dev libxkbcommon-dev \
        font-dejavu adwaita-icon-theme \
        pipewire-dev clang-dev clang-libclang \
    && rustup component add rustfmt clippy
# the same commit as the glassine-ui dependency in crates/app/Cargo.toml
ARG UI_REF=b717f2f5ee0094de87a1f083198d0171f9d96812
RUN git clone -q https://github.com/GlassineOS/ui /tmp/ui \
    && git -C /tmp/ui checkout -q $UI_REF \
    && make -C /tmp/ui install PREFIX=/usr \
    && rm -rf /tmp/ui
# the libraries are shared (the tablet has them): link the C runtime dynamically too
ENV RUSTFLAGS="-C target-feature=-crt-static"
