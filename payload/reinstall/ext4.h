#pragma once
#include <stddef.h>

/* Reads, without writing, which image the bootc install on the ext4 at fd
 * follows: the container-image-reference of the newest deployment's
 * .origin file in /ostree/deploy/<stateroot>/deploy/, as `bootc switch`
 * and `bootc upgrade` keep it. Writes the reference without its ostree
 * transport (e.g. "ghcr.io/eseiker/ps5-bazzite:latest") to ref.
 * Returns 0, or -1 with a message in err. */
int ext4_image_ref(int fd, char *ref, size_t n, char *err, size_t errlen);
