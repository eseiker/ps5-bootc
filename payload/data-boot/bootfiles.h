#pragma once
#include <stddef.h>
#include <stdint.h>

/* Takes the files ps5-linux-loader starts out of the stream of a
 * ps5-<variant>-disk blob (a zstd-compressed disk image, see
 * disk/make-disk.sh), without the rest of the download: the image's GPT
 * names the FAT32 partition "ps5boot", which comes first on the disk,
 * and that holds bzImage, initrd.img, install.img, cmdline.txt and
 * vram.txt at their 8.3 names. It keeps the partition's start in memory
 * until the root directory and every file in it that it looks for are
 * there. */

struct bootfiles;

struct bootfiles *bootfiles_new(void);
/* Feeds compressed bytes. Returns 0 when it needs more, 1 when it has
 * all the files (feed no more), -1 with bootfiles_error() set. */
int bootfiles_feed(struct bootfiles *b, const void *data, size_t n);
/* After 1: the file of that name ("bzImage", ...), or NULL when the FAT
 * has no such file. */
const uint8_t *bootfiles_get(struct bootfiles *b, const char *name,
                             size_t *size);
const char *bootfiles_error(struct bootfiles *b);
uint64_t bootfiles_fed(struct bootfiles *b);
void bootfiles_free(struct bootfiles *b);
