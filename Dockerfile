FROM node:26.15.1-alpine@sha256:5f34ae846dc28d3666d2929d94301a3cf79ca946c36f467525ee869dfb171e33 AS site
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
