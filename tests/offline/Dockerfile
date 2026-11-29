# Verification-only air-gap shell. Both base images must already be present; the build is run with
# --network none. BusyBox is test instrumentation for loopback HTTP calls and is not part of the
# Mentis transfer package or installed application.
FROM alpine:3.22 AS verify

FROM debian:bookworm-slim
ARG INSTALL_ARCHIVE
ARG UPDATE_ARCHIVE
RUN useradd --system --uid 10001 --home-dir /srv/mentis --create-home mentis \
    && mkdir -p /transfer/install /transfer/update \
    && chown -R mentis:mentis /srv/mentis
COPY --from=verify /bin/busybox /verify/busybox
COPY --from=verify /lib/ld-musl-x86_64.so.1 /lib/ld-musl-x86_64.so.1
COPY ${INSTALL_ARCHIVE} /transfer/install.tar.gz
COPY ${UPDATE_ARCHIVE} /transfer/update.tar.gz
RUN tar -xzf /transfer/install.tar.gz -C /transfer/install --strip-components=1 \
    && tar -xzf /transfer/update.tar.gz -C /transfer/update --strip-components=1 \
    && chmod -R a+rX /transfer
USER mentis
CMD ["/bin/sleep", "infinity"]
