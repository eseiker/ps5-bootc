#include "bootfiles.h"

#include <ctype.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "zstd.h"

#define SECTOR 512
#define GPT_AREA (1u << 20) /* the GPT must lie in the first MiB */
/* How much of the FAT partition it keeps at most. The files come right
 * after the FATs and the root directory of a freshly made FAT32. */
#define MAX_KEEP (256u << 20)

static const char *const names[] = {"bzImage", "initrd.img", "install.img",
                                    "cmdline.txt", "vram.txt"};
#define NFILES (sizeof(names) / sizeof(names[0]))

struct bootfiles {
  ZSTD_DStream *zd;
  uint8_t *zout;
  size_t zout_size;
  uint64_t fed, pos; /* compressed bytes in, image offset out */
  uint8_t gpt[GPT_AREA];
  uint64_t part_start, part_size; /* bytes; part_size 0 = GPT not read */
  uint8_t *fat;                   /* the partition from its start */
  size_t fat_len, fat_cap;
  size_t need; /* fat_len at which to look again */
  int done, failed;
  struct {
    uint8_t *data;
    size_t size;
    int found;
  } file[NFILES];
  char err[256];
};

static int fail(struct bootfiles *b, const char *fmt, ...) {
  va_list ap;
  va_start(ap, fmt);
  vsnprintf(b->err, sizeof(b->err), fmt, ap);
  va_end(ap);
  b->failed = 1;
  return -1;
}

static uint64_t le(const uint8_t *p, int n) {
  uint64_t v = 0;
  for (int i = n - 1; i >= 0; i--)
    v = v << 8 | p[i];
  return v;
}

/* Finds the "ps5boot" entry in the GPT. */
static int read_gpt(struct bootfiles *b) {
  const uint8_t *h = b->gpt + SECTOR;
  if (memcmp(h, "EFI PART", 8))
    return fail(b, "the image has no GPT");
  uint64_t lba = le(h + 72, 8);
  uint32_t num = le(h + 80, 4), size = le(h + 84, 4);
  if (size < 128 || lba * SECTOR + (uint64_t)num * size > GPT_AREA)
    return fail(b, "unexpected GPT layout");
  for (uint32_t i = 0; i < num; i++) {
    const uint8_t *e = b->gpt + lba * SECTOR + (uint64_t)i * size;
    char name[37] = {0};
    for (int c = 0; c < 36; c++) /* UTF-16LE, ASCII only */
      name[c] = e[56 + 2 * c + 1] ? '?' : e[56 + 2 * c];
    if (strcmp(name, "ps5boot"))
      continue;
    uint64_t first = le(e + 32, 8), last = le(e + 40, 8);
    if (first * SECTOR < GPT_AREA || last < first)
      return fail(b, "bad ps5boot entry in the image");
    b->part_start = first * SECTOR;
    b->part_size = (last - first + 1) * SECTOR;
    return 0;
  }
  return fail(b, "the image has no ps5boot partition");
}

/* "initrd.img" -> "INITRD  IMG". Returns -1 if it has no 8.3 form. */
static int short_name(const char *name, char out[11]) {
  const char *dot = strchr(name, '.');
  size_t base = dot ? (size_t)(dot - name) : strlen(name);
  size_t ext = dot ? strlen(dot + 1) : 0;
  if (!base || base > 8 || ext > 3)
    return -1;
  memset(out, ' ', 11);
  for (size_t i = 0; i < base; i++)
    out[i] = toupper((unsigned char)name[i]);
  for (size_t i = 0; i < ext; i++)
    out[8 + i] = toupper((unsigned char)dot[1 + i]);
  return 0;
}

static uint64_t next(const uint8_t *fat, uint64_t c, uint64_t nclus) {
  uint64_t n = le(fat + 4 * c, 4) & 0x0FFFFFFF;
  return n >= 2 && n < nclus ? n : 0;
}

/* Tries to read the files out of b->fat. Returns 1 when done, 0 when it
 * needs b->need bytes, -1 on an error. */
static int parse(struct bootfiles *b) {
  const uint8_t *f = b->fat;
  size_t len = b->fat_len;
  if (len < SECTOR) {
    b->need = SECTOR;
    return 0;
  }
  if (le(f + 11, 2) != SECTOR || f[510] != 0x55 || f[511] != 0xAA ||
      le(f + 17, 2) != 0 || memcmp(f + 82, "FAT32   ", 8))
    return fail(b, "the ps5boot partition is not FAT32");
  uint64_t spc = f[13], rsvd = le(f + 14, 2), nfats = f[16];
  uint64_t fatsz = le(f + 36, 4), root = le(f + 44, 4);
  if (!spc || !rsvd || !nfats || !fatsz)
    return fail(b, "bad FAT32 boot sector");
  uint64_t csize = spc * SECTOR, fat0 = rsvd * SECTOR;
  uint64_t data = (rsvd + nfats * fatsz) * SECTOR;
  uint64_t nclus = (b->part_size - data) / csize + 2;
  if (fat0 + fatsz * SECTOR > len) {
    b->need = fat0 + fatsz * SECTOR;
    return 0;
  }
  /* Next cluster, 0 at the end of a chain or on a bad entry. */
#define NEXT(c) next(f + fat0, (c), nclus)
#define AT(c) (data + ((c) - 2) * csize)

  char want[NFILES][11];
  for (size_t i = 0; i < NFILES; i++)
    short_name(names[i], want[i]);
  struct {
    uint64_t first, size;
  } ent[NFILES] = {{0}};

  /* The root directory, a cluster chain. */
  uint64_t c = root, steps = 0;
  int end = 0;
  while (!end) {
    if (c < 2 || c >= nclus || ++steps > nclus)
      return fail(b, "bad root directory chain");
    if (AT(c) + csize > len) {
      b->need = AT(c) + csize;
      return 0;
    }
    for (uint64_t o = 0; o < csize; o += 32) {
      const uint8_t *d = f + AT(c) + o;
      if (!d[0]) {
        end = 1;
        break;
      }
      if (d[0] == 0xE5 || (d[11] & 0x0F) == 0x0F || (d[11] & 0x18))
        continue;
      for (size_t i = 0; i < NFILES; i++)
        if (!memcmp(d, want[i], 11)) {
          ent[i].first = le(d + 20, 2) << 16 | le(d + 26, 2);
          ent[i].size = le(d + 28, 4);
          b->file[i].found = 1;
        }
    }
    if (!end && !(c = NEXT(c)))
      end = 1;
  }

  /* Every file found must be in memory, cluster by cluster. */
  for (size_t i = 0; i < NFILES; i++) {
    if (!b->file[i].found || !ent[i].size)
      continue;
    uint64_t left = ent[i].size;
    for (c = ent[i].first, steps = 0; left; c = NEXT(c)) {
      if (c < 2 || ++steps > nclus)
        return fail(b, "bad cluster chain of %s", names[i]);
      if (AT(c) + csize > len) {
        b->need = AT(c) + csize;
        return 0;
      }
      left -= left < csize ? left : csize;
    }
  }
  for (size_t i = 0; i < NFILES; i++) {
    if (!b->file[i].found)
      continue;
    uint64_t left = ent[i].size, at = 0;
    b->file[i].size = ent[i].size;
    b->file[i].data = malloc(ent[i].size ? ent[i].size : 1);
    if (!b->file[i].data)
      return fail(b, "out of memory");
    for (c = ent[i].first; left; c = NEXT(c)) {
      uint64_t n = left < csize ? left : csize;
      memcpy(b->file[i].data + at, f + AT(c), n);
      at += n;
      left -= n;
    }
  }
#undef NEXT
#undef AT
  return 1;
}

/* Decompressed bytes at image offset b->pos. */
static int out(struct bootfiles *b, const uint8_t *p, size_t n) {
  while (n && !b->done) {
    size_t take = n;
    if (b->pos < GPT_AREA) {
      take = GPT_AREA - b->pos < n ? GPT_AREA - b->pos : n;
      memcpy(b->gpt + b->pos, p, take);
      if (b->pos + take == GPT_AREA && read_gpt(b))
        return -1;
    } else if (!b->part_size) {
      return fail(b, "no GPT read");
    } else if (b->pos < b->part_start) {
      if (take > b->part_start - b->pos)
        take = b->part_start - b->pos;
    } else {
      uint64_t o = b->pos - b->part_start;
      uint64_t keep = b->part_size < MAX_KEEP ? b->part_size : MAX_KEEP;
      if (o >= keep)
        return fail(b, "the boot files are not in the first %llu MiB of "
                       "the FAT partition",
                    (unsigned long long)(keep >> 20));
      if (take > keep - o)
        take = keep - o;
      if (b->fat_len + take > b->fat_cap) {
        size_t cap = b->fat_cap ? b->fat_cap : 8u << 20;
        while (cap < b->fat_len + take)
          cap *= 2;
        uint8_t *nf = realloc(b->fat, cap);
        if (!nf)
          return fail(b, "out of memory");
        b->fat = nf;
        b->fat_cap = cap;
      }
      memcpy(b->fat + b->fat_len, p, take);
      b->fat_len += take;
      if (b->fat_len >= b->need) {
        int r = parse(b);
        if (r < 0)
          return -1;
        if (r > 0)
          b->done = 1;
      }
    }
    b->pos += take;
    p += take;
    n -= take;
  }
  return 0;
}

struct bootfiles *bootfiles_new(void) {
  struct bootfiles *b = calloc(1, sizeof(*b));
  if (!b)
    return NULL;
  b->zd = ZSTD_createDStream();
  b->zout_size = ZSTD_DStreamOutSize();
  b->zout = malloc(b->zout_size);
  if (!b->zd || !b->zout) {
    bootfiles_free(b);
    return NULL;
  }
  ZSTD_initDStream(b->zd);
  return b;
}

int bootfiles_feed(struct bootfiles *b, const void *data, size_t n) {
  if (b->failed)
    return -1;
  if (b->done)
    return 1;
  b->fed += n;
  ZSTD_inBuffer in = {data, n, 0};
  for (;;) {
    ZSTD_outBuffer o = {b->zout, b->zout_size, 0};
    size_t r = ZSTD_decompressStream(b->zd, &o, &in);
    if (ZSTD_isError(r))
      return fail(b, "zstd: %s", ZSTD_getErrorName(r));
    if (out(b, b->zout, o.pos))
      return -1;
    if (b->done)
      return 1;
    if (r == 0 && in.pos == in.size)
      return fail(b, "the image ended before the boot files");
    if (in.pos == in.size && o.pos < o.size)
      return 0;
  }
}

const uint8_t *bootfiles_get(struct bootfiles *b, const char *name,
                             size_t *size) {
  for (size_t i = 0; i < NFILES; i++)
    if (!strcmp(names[i], name) && b->file[i].found) {
      *size = b->file[i].size;
      return b->file[i].data;
    }
  return NULL;
}

const char *bootfiles_error(struct bootfiles *b) { return b->err; }
uint64_t bootfiles_fed(struct bootfiles *b) { return b->fed; }

void bootfiles_free(struct bootfiles *b) {
  if (!b)
    return;
  ZSTD_freeDStream(b->zd);
  free(b->zout);
  free(b->fat);
  for (size_t i = 0; i < NFILES; i++)
    free(b->file[i].data);
  free(b);
}
