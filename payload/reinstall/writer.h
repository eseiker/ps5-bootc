#pragma once
#include <stddef.h>
#include <stdint.h>
#include <sys/types.h>

/* Turns the stream of a ps5-<variant>-disk blob (a zstd-compressed disk
 * image) into writes to the root partition of the stick, at fd. It reads
 * the image's GPT, takes the partition named "ps5root" and writes only
 * that one. The first HEAD_SIZE bytes of the partition (the ext4
 * superblock and group descriptors) are kept back and written by
 * writer_finish() only once the blob is complete and its digest checks
 * out. Until then the old superblock stays, so a failed run leaves a
 * partition that the next run still recognises. */

#define HEAD_SIZE (1u << 20)

struct writer;

/* fd: the target partition, open for writing; target_size: its size.
 * digest: "sha256:<hex>" of the blob, blob_size: its size. */
struct writer *writer_new(int fd, uint64_t target_size, const char *digest,
                          uint64_t blob_size);
/* Feeds compressed bytes. Returns 0, or -1 with writer_error() set. */
int writer_feed(struct writer *w, const void *data, size_t n);
/* Checks size, digest and that the partition was complete, then writes
 * the head. Returns 0 on success. */
int writer_finish(struct writer *w);
const char *writer_error(struct writer *w);
uint64_t writer_fed(struct writer *w);     /* compressed bytes so far */
uint64_t writer_written(struct writer *w); /* partition bytes so far */
uint64_t writer_part_size(struct writer *w); /* 0 until the GPT is read */
void writer_free(struct writer *w);
