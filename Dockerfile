# ember-server in a small container.
#
#   docker build -t ember-server .
#   docker run -p 8080:8080 -v ember-data:/data ember-server
#
# Settings are environment variables; see crates/ember-server/src/main.rs.
# HTTPS root certificates are built into the binary (webpki-roots), so the
# runtime image needs nothing installed.
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --profile server --locked -p ember-server

FROM debian:bookworm-slim
RUN useradd --system --home-dir /data ember && mkdir -p /data && chown ember /data
COPY --from=build /src/target/server/ember-server /usr/local/bin/ember-server
USER ember
ENV EMBER_DB=/data/ember.db \
    EMBER_ADDR=0.0.0.0:8080
VOLUME /data
EXPOSE 8080
CMD ["ember-server"]
