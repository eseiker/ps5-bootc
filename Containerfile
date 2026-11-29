# One Containerfile for every variant. Only BASE_IMAGE changes:
#   podman build --build-arg BASE_IMAGE=ghcr.io/ublue-os/bazzite:stable .
# BASE_IMAGE must be an x86_64 bootc image (Fedora or EL family for now).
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
# LINT=0 only for local builds under rosetta, where lint fails with
# "Function not implemented (os error 38)". CI always lints.
ARG LINT=1
RUN [ "$LINT" = 0 ] || bootc container lint
