# Verification-only air-gap shell. Every FROM image must already be present; the build is run with
# --network none. BusyBox (loopback HTTP calls) and strace (the record of every connection a
# process attempts) are test instrumentation and are not part of any Mentis transfer package or
# installed application. The tracer image is made once, beforehand, from tracer.Dockerfile.
FROM alpine:3.22 AS verify
FROM mentis-offline-tracer:bookworm AS tracer

FROM debian:bookworm-slim
ARG INSTALL_ARCHIVE
ARG UPDATE_ARCHIVE
RUN useradd --system --uid 10001 --home-dir /srv/mentis --create-home mentis \
    && mkdir -p /transfer/install /transfer/update \
    && chown -R mentis:mentis /srv/mentis
COPY --from=verify /bin/busybox /verify/busybox
COPY --from=verify /lib/ld-musl-x86_64.so.1 /lib/ld-musl-x86_64.so.1
COPY --from=tracer /usr/bin/strace /verify/strace
COPY --from=tracer /usr/lib/x86_64-linux-gnu/libunwind*.so* /usr/lib/x86_64-linux-gnu/
COPY ${INSTALL_ARCHIVE} /transfer/install.tar.gz
COPY ${UPDATE_ARCHIVE} /transfer/update.tar.gz
RUN tar -xzf /transfer/install.tar.gz -C /transfer/install --strip-components=1 \
    && tar -xzf /transfer/update.tar.gz -C /transfer/update --strip-components=1 \
    && chmod -R a+rX /transfer
USER mentis
CMD ["/bin/sleep", "infinity"]
