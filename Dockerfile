# syntax=docker/dockerfile:1
FROM node:22-bookworm-slim AS discord-deps
WORKDIR /discord
COPY scripts/discord/package.json scripts/discord/package-lock.json ./
RUN npm ci --omit=dev

# The CPU image is the default; --build-arg NOVA_FEATURES=gpu enables Vulkan Whisper.
FROM rust:1.100.0-trixie AS builder
ARG NOVA_FEATURES=cpu
RUN apt-get update && apt-get install -y --no-install-recommends \
    clang libclang-dev cmake pkg-config libvulkan-dev glslc ca-certificates \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY persona ./persona
# Cargo compares file times, so mark the source as new: an edit made during an earlier build must count.
# Keep compiled dependencies between builds. The program leaves the cache so the next stage can copy it.
RUN --mount=type=cache,target=/build/target --mount=type=cache,target=/usr/local/cargo/registry \
    find src persona -type f -exec touch {} + && case "$NOVA_FEATURES" in \
      cpu) cargo build --release --locked --no-default-features --bin listen ;; \
      gpu) cargo build --release --locked --no-default-features --features gpu --bin listen ;; \
      *) echo 'NOVA_FEATURES must be cpu or gpu' >&2; exit 2 ;; \
    esac \
    && mkdir -p /out && cp target/release/listen /out/listen

FROM debian:trixie-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates ffmpeg libopus0 libstdc++6 libvulkan1 mesa-vulkan-drivers \
    chromium libegl1 libgl1-mesa-dri libgles2 \
    openssl pipewire-bin procps pulseaudio-utils python3 python3-venv vulkan-tools \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY scripts/mumble/requirements.txt /tmp/mumble-requirements.txt
# Pin the transitive dependency as well: the project requirements pin pymumble-rev.
RUN python3 -m venv /opt/mumble-venv \
    && /opt/mumble-venv/bin/pip install --no-cache-dir \
       -r /tmp/mumble-requirements.txt 'protobuf==7.37.1' \
    && rm -f /tmp/mumble-requirements.txt
COPY --from=builder /out/listen /usr/local/bin/nova-listen
COPY persona ./persona
COPY skills ./skills
COPY licenses /app/licenses
COPY assets/animations ./assets/animations
RUN --mount=type=bind,target=/ctx if [ -d /ctx/stage ]; then cp -a /ctx/stage ./stage; fi
COPY scripts/mumble/nova_mumble.py scripts/mumble/nova_video.py ./scripts/mumble/
COPY scripts/discord/package.json scripts/discord/nova-discord.mjs scripts/discord/audio.mjs scripts/discord/routes.mjs ./scripts/discord/
COPY --from=discord-deps /discord/node_modules ./scripts/discord/node_modules
COPY --from=discord-deps /usr/local/bin/node /usr/local/bin/node
COPY docker-entrypoint.sh /usr/local/bin/nova-entrypoint
ENV NOVA_MUMBLE_PYTHON=/opt/mumble-venv/bin/python \
    HOME=/tmp
ENTRYPOINT ["/bin/sh", "/usr/local/bin/nova-entrypoint"]
