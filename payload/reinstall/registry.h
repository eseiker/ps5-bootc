#pragma once
#include <stddef.h>
#include <stdint.h>

/* The disk image of a ps5-bootc image on ghcr.io: what the images
 * workflow pushes as ghcr.io/<owner>/ps5-<variant>-disk:<tag>, one zstd
 * layer. Shared by the reinstall and data-boot payloads. */
struct disk_blob {
  char repo[256];   /* <owner>/ps5-<variant>-disk */
  char tag[128];
  char auth[4096];  /* "Bearer <token>" */
  char digest[80];  /* sha256:<hex> */
  char title[400];  /* the layer's file name, or repo:tag */
  char url[1024];   /* the blob */
  uint64_t size;
};

/* ref: ghcr.io/<owner>/<name>[:tag], with or without -disk. Gets a
 * token and reads the manifest. Returns 0, or -1 with a message in err.
 * Needs http_init(). */
int disk_blob_find(const char *ref, struct disk_blob *b, char *err,
                   size_t errlen);
/* A new token into b->auth, for resuming after the blob host cut the
 * connection. */
int disk_blob_token(struct disk_blob *b, char *err, size_t errlen);
