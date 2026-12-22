FROM rust:1-slim AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY service service
RUN RUSTFLAGS="-C target-feature=+crt-static" CARGO_PROFILE_RELEASE_STRIP=symbols cargo build --locked --release

FROM alpine:3.22
COPY --from=build /build/target/release/swarmd /usr/local/bin/
WORKDIR /work
CMD ["swarmd", "watch", "/work"]
