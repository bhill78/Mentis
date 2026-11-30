# Verification-only air-gap shell. Both base images must already be present; the build is run with
# --network none. BusyBox is test instrumentation for loopback HTTP calls and is not part of the
# Mentis transfer package or installed application.
FROM alpine:3.22 AS verify

FROM debian:bookworm-slim
ARG INSTALL_ARCHIVE
ARG UPDATE_ARCHIVE
ARG RUNTIME_ARCHIVE
RUN useradd --system --uid 10001 --home-dir /srv/mentis --create-home mentis \
    && mkdir -p /transfer/install /transfer/update /opt/mentis-runtime/data \
    && chown -R mentis:mentis /srv/mentis
COPY --from=verify /bin/busybox /verify/busybox
COPY --from=verify /lib/ld-musl-x86_64.so.1 /lib/ld-musl-x86_64.so.1
COPY ${INSTALL_ARCHIVE} /transfer/install.tar.gz
COPY ${UPDATE_ARCHIVE} /transfer/update.tar.gz
COPY ${RUNTIME_ARCHIVE} /transfer/runtime.tar.gz
RUN tar -xzf /transfer/install.tar.gz -C /transfer/install --strip-components=1 \
    && tar -xzf /transfer/update.tar.gz -C /transfer/update --strip-components=1 \
    && tar -xzf /transfer/runtime.tar.gz -C /opt/mentis-runtime --strip-components=1 \
    && chmod -R a+rX /transfer /opt/mentis-runtime \
    && chown -R mentis:mentis /opt/mentis-runtime/data
USER mentis
CMD ["/bin/sleep", "infinity"]
