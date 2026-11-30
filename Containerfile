# Every variant: podman build --build-arg BASE_IMAGE=<x86_64 Fedora/EL bootc image> .
ARG BASE_IMAGE=quay.io/fedora/fedora-bootc:45
ARG KERNEL_IMAGE=ghcr.io/eseiker/ps5-kernel:latest

FROM ${KERNEL_IMAGE} AS kernel

FROM scratch AS ctx
COPY build /

FROM ${BASE_IMAGE}
RUN --mount=type=bind,from=ctx,src=/,dst=/ctx \
    --mount=type=bind,from=kernel,src=/,dst=/ctx-kernel \
    --mount=type=tmpfs,dst=/tmp \
    /ctx/build.sh
# LINT=0: local builds under rosetta only.
ARG LINT=1
RUN [ "$LINT" = 0 ] || bootc container lint
