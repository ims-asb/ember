# stoke-server in a small container.
#
#   docker build -t stoke-server .
#   docker run -p 8080:8080 -v stoke-data:/data stoke-server
#
# Settings are environment variables; see crates/stoke-server/src/main.rs.
# HTTPS root certificates are built into the binary (webpki-roots), so the
# runtime image needs nothing installed.
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p stoke-server

FROM debian:bookworm-slim
RUN useradd --system --home-dir /data stoke && mkdir -p /data && chown stoke /data
COPY --from=build /src/target/release/stoke-server /usr/local/bin/stoke-server
USER stoke
ENV STOKE_DB=/data/stoke.db \
    STOKE_ADDR=0.0.0.0:8080
VOLUME /data
EXPOSE 8080
CMD ["stoke-server"]
