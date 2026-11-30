# The verification tracer, built once on a connected build host:
#   docker build -t mentis-offline-tracer:bookworm -f tests/offline/tracer.Dockerfile tests/offline
FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends strace \
    && rm -rf /var/lib/apt/lists/*
