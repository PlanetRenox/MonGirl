FROM node:26.13.1-alpine@sha256:6bd9ab43c0ec0190ca7b2d193906cb8b7edf6e7f4afa43ddeccd6452710bffb5 AS site
WORKDIR /src
COPY art/mongirl.svg art/
COPY site site
RUN cd site && npm ci --no-audit --no-fund && npm run build && find dist -type f -exec gzip -9k {} +

FROM rust:1.100.0-alpine@sha256:8d0e82abfdf9a38071e07cabc5afba4ddbe077631a80e4e742a760c38beadc33 AS server
WORKDIR /src
COPY docs/API.md docs/
COPY server server
RUN cd server && cargo build --release --locked && mkdir /data

FROM scratch
LABEL org.opencontainers.image.source=https://github.com/PlanetRenox/MonGirl
COPY --from=site /src/site/dist /site
COPY --from=server /src/server/target/release/mongirl /mongirl
COPY --from=server --chown=65532:65532 /data /data
USER 65532:65532
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=60s --timeout=6s --start-period=10s CMD ["/mongirl", "health"]
ENTRYPOINT ["/mongirl"]
