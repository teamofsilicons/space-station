# The server and nothing else, for a pod. The pages are on Vercel; the CLI is built by a release.
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
# Kept between builds on one computer; not a part of the image.
RUN --mount=type=cache,target=/src/target --mount=type=cache,target=/usr/local/cargo/registry \
    cargo build --release --locked -p space-station-backend --bin space-station-backend \
    && install -D target/release/space-station-backend /out/server

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /out/server /server
EXPOSE 8080
ENTRYPOINT ["/server"]
