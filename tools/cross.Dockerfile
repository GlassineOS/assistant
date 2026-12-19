# The aarch64 (musl) cross build image: the dev image plus zig as the C/C++ cross compiler.
# The tablet runs Alpine (musl); everything is linked statically.
ARG BASE=glassine-assistant-dev  # build with --build-arg BASE=<your local tag> to use another
FROM ${BASE}
RUN apk add --no-cache zig && rustup target add aarch64-unknown-linux-musl
