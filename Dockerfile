# The `butter` command line, for CI pipelines.
#
#   docker build -t butter .
#   docker run --rm -v "$PWD:/work" butter test . --env ci

FROM rust:1.100-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
# The version `butter --version` prints.
ARG BUTTER_VERSION=dev
RUN cargo build --release --locked -p butter-cli --features static \
    && cp target/release/butter /butter

# Only the binary, for `docker build --target binary --output out .`
FROM scratch AS binary
COPY --from=build /butter /butter

# Alpine rather than an empty image: CI systems run their steps in a shell.
FROM alpine:3
RUN apk add --no-cache ca-certificates git
COPY --from=build /butter /usr/local/bin/butter
WORKDIR /work
ENTRYPOINT ["butter"]
CMD ["--help"]
