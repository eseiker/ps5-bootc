ARG BASE_IMAGE=quay.io/fedora/fedora-bootc:45
# From kernel/build.sh (kernel/asahi/build.sh); CI passes ghcr.io/<owner>/<platform>-kernel(-ogc).
ARG KERNEL_IMAGE=localhost/ps5-kernel:latest

FROM ${KERNEL_IMAGE} AS kernel

FROM scratch AS ctx
COPY build /

FROM ${BASE_IMAGE}
# build/<platform>/
ARG PLATFORM=ps5
RUN --mount=type=bind,from=ctx,src=/,dst=/ctx \
    --mount=type=bind,from=kernel,src=/,dst=/ctx-kernel \
    --mount=type=tmpfs,dst=/run \
    --mount=type=tmpfs,dst=/tmp \
    /ctx/build.sh
# LINT=0: local builds under rosetta only. /boot/efi is on purpose (build.sh).
ARG LINT=1
RUN [ "$LINT" = 0 ] || bootc container lint --skip nonempty-boot
