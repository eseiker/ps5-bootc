/* Just enough of ext4 to read a few small files: extents, linear
 * directory blocks (htree directories read the same), no inline data. */
#include "ext4.h"

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define MAX_FILE (1u << 20)

struct fs {
  int fd;
  uint32_t bs, ipg, isize, dsize, first;
  int is64;
  char *err;
  size_t errlen;
};

static uint64_t le(const uint8_t *p, int n) {
  uint64_t v = 0;
  for (int i = n - 1; i >= 0; i--)
    v = v << 8 | p[i];
  return v;
}

static int fail(struct fs *f, const char *msg) {
  snprintf(f->err, f->errlen, "ext4: %s", msg);
  return -1;
}

/* Raw disk devices on PS5 OS (FreeBSD) only take whole sectors. */
static int rd(struct fs *f, void *buf, size_t n, uint64_t off) {
  uint64_t base = off & ~511ull;
  size_t len = (off + n - base + 511) & ~(size_t)511;
  uint8_t *tmp = malloc(len);
  int ok = tmp && pread(f->fd, tmp, len, (off_t)base) == (ssize_t)len;
  if (ok)
    memcpy(buf, tmp + (off - base), n);
  free(tmp);
  return ok ? 0 : fail(f, "read");
}

/* Reads inode ino into buf (f->isize bytes, at most 1024). */
static int inode(struct fs *f, uint32_t ino, uint8_t *buf) {
  uint8_t gd[64];
  uint32_t g = (ino - 1) / f->ipg, i = (ino - 1) % f->ipg;
  if (!ino || rd(f, gd, f->dsize, (uint64_t)(f->first + 1) * f->bs +
                                       (uint64_t)g * f->dsize))
    return -1;
  uint64_t table = le(gd + 8, 4);
  if (f->is64)
    table |= le(gd + 0x28, 4) << 32;
  return rd(f, buf, f->isize, table * f->bs + (uint64_t)i * f->isize);
}

/* Copies the blocks of the extent tree node at node into out. */
static int extents(struct fs *f, const uint8_t *node, uint8_t *out,
                   uint64_t size, int level) {
  if (le(node, 2) != 0xF30A || level > 5)
    return fail(f, "bad extent tree");
  int n = le(node + 2, 2), depth = le(node + 6, 2);
  uint8_t *blk = depth ? malloc(f->bs) : NULL;
  for (int e = 0; e < n; e++) {
    const uint8_t *x = node + 12 + 12 * e;
    if (depth) {
      uint64_t leaf = le(x + 4, 4) | le(x + 8, 2) << 32;
      if (!blk || rd(f, blk, f->bs, leaf * f->bs) ||
          extents(f, blk, out, size, level + 1)) {
        free(blk);
        return -1;
      }
      continue;
    }
    uint64_t lblk = le(x, 4), len = le(x + 4, 2);
    uint64_t start = le(x + 6, 2) << 32 | le(x + 8, 4);
    if (len > 32768)
      continue; /* uninitialized: reads as zeros */
    for (uint64_t b = 0; b < len; b++) {
      uint64_t at = (lblk + b) * f->bs;
      if (at >= size)
        break;
      uint64_t take = size - at < f->bs ? size - at : f->bs;
      if (rd(f, out + at, take, (start + b) * f->bs))
        return -1;
    }
  }
  free(blk);
  return 0;
}

/* Whole contents of inode ino; *size gets its size. Caller frees. */
static uint8_t *file(struct fs *f, uint32_t ino, uint64_t *size,
                     uint32_t *mtime, int *is_dir) {
  uint8_t in[1024];
  if (inode(f, ino, in))
    return NULL;
  uint32_t flags = le(in + 0x20, 4);
  *size = le(in + 4, 4) | le(in + 0x6C, 4) << 32;
  if (mtime)
    *mtime = le(in + 0x10, 4);
  if (is_dir)
    *is_dir = (le(in, 2) & 0xF000) == 0x4000;
  if (!(flags & 0x80000) || (flags & 0x10000000)) {
    fail(f, "not an extent file");
    return NULL;
  }
  if (*size > MAX_FILE) {
    fail(f, "file too big");
    return NULL;
  }
  uint8_t *out = calloc(1, *size + 1);
  if (!out || extents(f, in + 0x28, out, *size, 0)) {
    free(out);
    return NULL;
  }
  return out;
}

typedef int (*entry_fn)(struct fs *f, uint32_t ino, const char *name,
                        void *arg);

static int dir(struct fs *f, uint32_t ino, entry_fn fn, void *arg) {
  uint64_t size;
  int is_dir;
  uint8_t *d = file(f, ino, &size, NULL, &is_dir);
  if (!d)
    return -1;
  if (!is_dir) {
    free(d);
    return fail(f, "not a directory");
  }
  for (uint64_t off = 0; off + 8 <= size;) {
    uint32_t child = le(d + off, 4);
    uint32_t rec = le(d + off + 4, 2), nlen = d[off + 6];
    if (rec < 8 || off + rec > size || 8 + nlen > rec)
      break;
    char name[256];
    memcpy(name, d + off + 8, nlen);
    name[nlen] = 0;
    if (child && strcmp(name, ".") && strcmp(name, "..")) {
      int r = fn(f, child, name, arg);
      if (r) {
        free(d);
        return r;
      }
    }
    off += rec;
  }
  free(d);
  return 0;
}

struct find {
  const char *name;
  uint32_t ino;
};

static int find_fn(struct fs *f, uint32_t ino, const char *name, void *arg) {
  struct find *s = arg;
  (void)f;
  if (strcmp(name, s->name))
    return 0;
  s->ino = ino;
  return 1;
}

static uint32_t lookup(struct fs *f, uint32_t ino, const char *name) {
  struct find s = {name, 0};
  return dir(f, ino, find_fn, &s) == 1 ? s.ino : 0;
}

struct newest {
  char ref[512];
  uint32_t mtime;
  int found;
};

/* "container-image-reference=ostree-unverified-registry:ghcr.io/..."
 * -> "ghcr.io/..." (the part after the transport). */
static int origin_ref(const char *text, char *out, size_t n) {
  const char *p = strstr(text, "container-image-reference=");
  if (!p)
    return -1;
  p += strlen("container-image-reference=");
  size_t len = strcspn(p, "\r\n");
  char v[512];
  if (len >= sizeof(v))
    return -1;
  memcpy(v, p, len);
  v[len] = 0;
  const char *r = strstr(v, "docker://");
  if (r)
    r += 9;
  else if ((r = strstr(v, "registry:")))
    r += 9;
  else
    return -1;
  snprintf(out, n, "%s", r);
  return 0;
}

static int origin_fn(struct fs *f, uint32_t ino, const char *name,
                     void *arg) {
  struct newest *s = arg;
  size_t l = strlen(name);
  if (l < 8 || strcmp(name + l - 7, ".origin"))
    return 0;
  uint64_t size;
  uint32_t mtime;
  char ref[512];
  char *text = (char *)file(f, ino, &size, &mtime, NULL);
  if (!text)
    return -1;
  int ok = !origin_ref(text, ref, sizeof(ref));
  free(text);
  if (ok && (!s->found || mtime >= s->mtime)) {
    snprintf(s->ref, sizeof(s->ref), "%s", ref);
    s->mtime = mtime;
    s->found = 1;
  }
  return 0;
}

static int stateroot_fn(struct fs *f, uint32_t ino, const char *name,
                        void *arg) {
  (void)name;
  uint32_t d = lookup(f, ino, "deploy");
  return d ? dir(f, d, origin_fn, arg) : 0;
}

int ext4_image_ref(int fd, char *ref, size_t n, char *err, size_t errlen) {
  uint8_t sb[1024];
  struct fs f = {.fd = fd, .err = err, .errlen = errlen};
  if (rd(&f, sb, sizeof(sb), 1024))
    return -1;
  if (le(sb + 0x38, 2) != 0xEF53)
    return fail(&f, "no superblock");
  f.bs = 1024u << le(sb + 0x18, 4);
  f.ipg = le(sb + 0x28, 4);
  f.isize = le(sb + 0x58, 2);
  f.first = le(sb + 0x14, 4);
  f.is64 = (le(sb + 0x60, 4) & 0x80) != 0;
  f.dsize = f.is64 ? le(sb + 0xFE, 2) : 32;
  if (f.bs > 65536 || !f.ipg || f.isize < 128 || f.isize > 1024 ||
      f.dsize < 32 || f.dsize > 64)
    return fail(&f, "unsupported superblock");

  uint32_t ostree = lookup(&f, 2, "ostree");
  uint32_t deploy = ostree ? lookup(&f, ostree, "deploy") : 0;
  if (!deploy)
    return fail(&f, "no /ostree/deploy (not a bootc install?)");
  struct newest s = {0};
  if (dir(&f, deploy, stateroot_fn, &s) < 0)
    return -1;
  if (!s.found)
    return fail(&f, "no deployment with a container image");
  snprintf(ref, n, "%s", s.ref);
  return 0;
}
