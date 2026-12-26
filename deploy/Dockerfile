# Built by compose.yml with the repository as context. Two images: `app` and
# `backup`. No setting or secret is part of either.

FROM node:22-alpine AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci --ignore-scripts
COPY web/ ./
RUN npm run build

FROM rust:1.100-slim-trixie AS server
WORKDIR /src/server
COPY server/ ./
# Only the app: never --all-features, which would take the test stand-ins along.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/server/target \
    cargo build --release --locked --bin music-library && \
    cp target/release/music-library /music-library

FROM postgres:18-alpine AS backup
ARG APP_UID=10001
# ssh refuses to run for a user that has no passwd entry.
RUN apk add --no-cache age openssh-client-default && \
    { getent passwd "$APP_UID" >/dev/null || adduser -D -H -u "$APP_UID" backup; }
COPY --chmod=755 deploy/backup.sh /usr/local/bin/backup.sh
USER $APP_UID
ENTRYPOINT ["backup.sh"]
CMD ["schedule"]

FROM debian:trixie-slim AS app
ARG APP_UID=10001
# Debian's ffmpeg includes libmp3lame.
RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates ffmpeg && \
    rm -rf /var/lib/apt/lists/*
# The uid owns the SSH key and the config file on the host, so it can be chosen.
RUN useradd --non-unique --uid "$APP_UID" --user-group --no-create-home app && \
    install -d -o app -g app /var/cache/music
COPY --from=server /music-library /usr/local/bin/music-library
# The app looks for ../web/build from where it runs.
COPY --from=web /src/web/build /app/web/build
WORKDIR /app/server
ENV APP_CONFIG=/etc/music/config.toml APP_LISTEN=[::]:8080
USER app
ENTRYPOINT ["music-library"]
