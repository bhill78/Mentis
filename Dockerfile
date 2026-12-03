# Self-contained Mentis runtime. Build tools stay in the two builder stages; the final image has
# only the Rust application, built Fluid assets, and CA certificates. The Brain is never in the
# image: mount it at /var/lib/mentis/brain (normally by mounting /var/lib/mentis as a volume).
FROM node:24-bookworm AS fluid
WORKDIR /src/apps/fluid-web
COPY apps/fluid-web/package.json apps/fluid-web/package-lock.json ./
RUN npm ci
COPY apps/fluid-web/ ./
RUN npm run build

FROM rust:1.99.1-bookworm AS rust
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates/ ./crates/
# `mentis brain bootstrap` holds the welcome tour's screenshots in the program.
COPY mentis/bootstrap/screenshots/ ./mentis/bootstrap/screenshots/
RUN cargo build --locked --release -p mentis-server -p mentis-install --bin mentis-server --bin mentis-mcp --bin mentis

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --home /var/lib/mentis --create-home mentis
COPY --from=rust /src/target/release/mentis /opt/mentis/app/bin/mentis
COPY --from=rust /src/target/release/mentis-server /opt/mentis/app/bin/mentis-server
COPY --from=rust /src/target/release/mentis-mcp /opt/mentis/app/bin/mentis-mcp
COPY --from=fluid /src/apps/fluid-web/dist /opt/mentis/app/share/fluid
COPY crates/mentis-server/route-table.no-python.json /opt/mentis/app/share/route-table.json
RUN chown -R root:root /opt/mentis && chmod -R a-w /opt/mentis
USER mentis
VOLUME ["/var/lib/mentis"]
EXPOSE 8760
ENTRYPOINT ["/opt/mentis/app/bin/mentis", "container"]
