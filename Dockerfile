# Image du serveur de mesures et de l'agent (voir deploy/).
FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p runnerdeck-server

FROM alpine:3
# L'agent interroge Docker avec `docker ps` et `docker stats`.
RUN apk add --no-cache docker-cli
COPY --from=build /src/target/release/runnerdeck-server /usr/local/bin/
LABEL org.opencontainers.image.source=https://github.com/powange/runnerdeck
ENTRYPOINT ["runnerdeck-server"]
