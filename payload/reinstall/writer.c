#include "writer.h"

#include <errno.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include "sha256.h"
#include "zstd.h"

#define SECTOR 512
#define GPT_AREA (1u << 20)   /* the GPT must lie in the first MiB */
#define WBUF_SIZE (4u << 20)

struct writer {
  int fd;
  uint64_t target_size, blob_size, fed;
  char digest[80];
  struct sha256 sha;
  ZSTD_DStream *zd;
  size_t zret;          /* last result; 0 = frame complete and flushed */
  uint8_t *zout;
  size_t zout_size;

  uint64_t pos;         /* offset in the disk image */
  uint8_t *gpt;         /* first GPT_AREA bytes of the image */
  uint64_t part_start, part_size; /* bytes; part_size 0 = GPT not read */

  uint8_t *head;        /* first HEAD_SIZE bytes of the partition */
  uint8_t *wbuf;        /* pending bytes at partition offset wbuf_off */
  uint64_t wbuf_off;
  size_t wbuf_len;
  uint64_t written;
  int failed;
  char err[256];
};

static int fail(struct writer *w, const char *fmt, ...) {
  va_list ap;
  va_start(ap, fmt);
  vsnprintf(w->err, sizeof(w->err), fmt, ap);
  va_end(ap);
  w->failed = 1;
  return -1;
}

static uint64_t le(const uint8_t *p, int n) {
  uint64_t v = 0;
  for (int i = n - 1; i >= 0; i--)
    v = v << 8 | p[i];
  return v;
}

/* Finds the "ps5root" entry in the GPT at w->gpt. */
static int read_gpt(struct writer *w) {
  const uint8_t *h = w->gpt + SECTOR;
  if (memcmp(h, "EFI PART", 8))
    return fail(w, "the image has no GPT");
  uint64_t lba = le(h + 72, 8);
  uint32_t num = le(h + 80, 4), size = le(h + 84, 4);
  if (size < 128 || lba * SECTOR + (uint64_t)num * size > GPT_AREA)
    return fail(w, "unexpected GPT layout");
  for (uint32_t i = 0; i < num; i++) {
    const uint8_t *e = w->gpt + lba * SECTOR + (uint64_t)i * size;
    char name[37] = {0};
    for (int c = 0; c < 36; c++) /* UTF-16LE, ASCII only */
      name[c] = e[56 + 2 * c + 1] ? '?' : e[56 + 2 * c];
    if (strcmp(name, "ps5root"))
      continue;
    uint64_t first = le(e + 32, 8), last = le(e + 40, 8);
    if (!first || last < first)
      return fail(w, "bad ps5root entry in the image");
    w->part_start = first * SECTOR;
    w->part_size = (last - first + 1) * SECTOR;
    if (w->part_start < GPT_AREA || w->part_size <= HEAD_SIZE)
      return fail(w, "unexpected ps5root partition in the image");
    if (w->part_size > w->target_size)
      return fail(w,
                  "the image's root (%llu MiB) does not fit the stick's "
                  "root partition (%llu MiB)",
                  (unsigned long long)(w->part_size >> 20),
                  (unsigned long long)(w->target_size >> 20));
    return 0;
  }
  return fail(w, "the image has no ps5root partition");
}

static int flush(struct writer *w) {
  size_t done = 0;
  while (done < w->wbuf_len) {
    ssize_t n = pwrite(w->fd, w->wbuf + done, w->wbuf_len - done,
                       (off_t)(w->wbuf_off + done));
    if (n <= 0)
      return fail(w, "write at %llu failed: %s",
                  (unsigned long long)(w->wbuf_off + done),
                  n < 0 ? strerror(errno) : "short write");
    done += n;
  }
  w->written += w->wbuf_len;
  w->wbuf_off += w->wbuf_len;
  w->wbuf_len = 0;
  return 0;
}

/* Decompressed bytes at image offset w->pos. */
static int out(struct writer *w, const uint8_t *p, size_t n) {
  while (n) {
    size_t take = n;
    if (w->pos < GPT_AREA) {
      take = GPT_AREA - w->pos < n ? GPT_AREA - w->pos : n;
      memcpy(w->gpt + w->pos, p, take);
      if (w->pos + take == GPT_AREA && read_gpt(w))
        return -1;
    } else if (!w->part_size) {
      return fail(w, "no GPT read");
    } else if (w->pos >= w->part_start &&
               w->pos < w->part_start + w->part_size) {
      uint64_t o = w->pos - w->part_start;
      uint64_t left = w->part_size - o;
      if (take > left)
        take = left;
      if (o < HEAD_SIZE) {
        if (take > HEAD_SIZE - o)
          take = HEAD_SIZE - o;
        memcpy(w->head + o, p, take);
      } else {
        if (take > WBUF_SIZE - w->wbuf_len)
          take = WBUF_SIZE - w->wbuf_len;
        memcpy(w->wbuf + w->wbuf_len, p, take);
        w->wbuf_len += take;
        if (w->wbuf_len == WBUF_SIZE && flush(w))
          return -1;
      }
    } else if (w->pos < w->part_start) {
      /* the FAT partition: it stays as it is on the stick */
      if (take > w->part_start - w->pos)
        take = w->part_start - w->pos;
    }
    /* else: past ps5root (backup GPT), dropped */
    w->pos += take;
    p += take;
    n -= take;
  }
  return 0;
}

struct writer *writer_new(int fd, uint64_t target_size, const char *digest,
                          uint64_t blob_size) {
  struct writer *w = calloc(1, sizeof(*w));
  if (!w)
    return NULL;
  w->fd = fd;
  w->target_size = target_size;
  w->blob_size = blob_size;
  snprintf(w->digest, sizeof(w->digest), "%s", digest);
  sha256_init(&w->sha);
  w->zd = ZSTD_createDStream();
  w->zout_size = ZSTD_DStreamOutSize();
  w->zout = malloc(w->zout_size);
  w->gpt = malloc(GPT_AREA);
  w->head = malloc(HEAD_SIZE);
  w->wbuf = malloc(WBUF_SIZE);
  w->wbuf_off = HEAD_SIZE;
  if (!w->zd || !w->zout || !w->gpt || !w->head || !w->wbuf) {
    writer_free(w);
    return NULL;
  }
  ZSTD_initDStream(w->zd);
  return w;
}

int writer_feed(struct writer *w, const void *data, size_t n) {
  if (w->failed)
    return -1;
  w->fed += n;
  if (w->fed > w->blob_size)
    return fail(w, "more data than the blob size");
  sha256_update(&w->sha, data, n);
  ZSTD_inBuffer in = {data, n, 0};
  for (;;) {
    ZSTD_outBuffer o = {w->zout, w->zout_size, 0};
    w->zret = ZSTD_decompressStream(w->zd, &o, &in);
    if (ZSTD_isError(w->zret))
      return fail(w, "zstd: %s", ZSTD_getErrorName(w->zret));
    if (out(w, w->zout, o.pos))
      return -1;
    /* A full output buffer may leave more output behind, unless the
     * frame just ended (0): another call would only start waiting for
     * a next frame, and zret would no longer say it ended. */
    if (in.pos == in.size && (o.pos < o.size || w->zret == 0))
      return 0;
  }
}

int writer_finish(struct writer *w) {
  char hex[65];
  if (w->failed)
    return -1;
  if (w->fed != w->blob_size)
    return fail(w, "download stopped at %llu of %llu bytes",
                (unsigned long long)w->fed,
                (unsigned long long)w->blob_size);
  sha256_hex(&w->sha, hex);
  if (strncmp(w->digest, "sha256:", 7) || strcmp(w->digest + 7, hex))
    return fail(w, "digest mismatch: got sha256:%s", hex);
  if (w->zret != 0)
    return fail(w, "the zstd stream is incomplete");
  if (!w->part_size || w->pos < w->part_start + w->part_size)
    return fail(w, "the image ends inside the root partition");
  if (flush(w))
    return -1;
  if (fsync(w->fd) && errno != EINVAL && errno != ENODEV && errno != ENOTSUP)
    return fail(w, "fsync: %s", strerror(errno));

  /* Everything else is on the stick: now the superblock. */
  if (pwrite(w->fd, w->head, HEAD_SIZE, 0) != (ssize_t)HEAD_SIZE)
    return fail(w, "writing the root's first MiB failed: %s", strerror(errno));
  fsync(w->fd);
  uint8_t *check = w->gpt; /* not needed any more */
  if (pread(w->fd, check, HEAD_SIZE, 0) != (ssize_t)HEAD_SIZE ||
      memcmp(check, w->head, HEAD_SIZE))
    return fail(w, "the root's first MiB reads back differently");
  w->written += HEAD_SIZE;
  return 0;
}

const char *writer_error(struct writer *w) { return w->err; }
uint64_t writer_fed(struct writer *w) { return w->fed; }
uint64_t writer_written(struct writer *w) { return w->written; }
uint64_t writer_part_size(struct writer *w) { return w->part_size; }

void writer_free(struct writer *w) {
  if (!w)
    return;
  ZSTD_freeDStream(w->zd);
  free(w->zout);
  free(w->gpt);
  free(w->head);
  free(w->wbuf);
  free(w);
}
