# The build and check image (make docker-check): the pinned Rust image plus the tools
# `make check` needs. CI uses the same steps.
FROM rust:1.99-alpine3.24
RUN apk add --no-cache musl-dev make dbus && rustup component add rustfmt clippy
