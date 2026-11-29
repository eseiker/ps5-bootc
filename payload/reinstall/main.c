/* ps5-bootc reinstall: writes the newest ps5-<variant>-disk image to the
 * Linux stick from PS5 OS, so a new install needs no other computer.
 *
 * 1. Finds the stick's root: the one /dev/daNpM whose ext4 label is
 *    "ps5root". Never opens whole disks, the internal SSD or the flash.
 * 2. Installs the image that the install on it follows (what `bootc
 *    status` shows, read from its ostree .origin files, ext4.c). An
 *    image named in ps5-reinstall.txt on the FAT partition, next to
 *    bzImage, wins over it, e.g. "ghcr.io/eseiker/ps5-aurora:latest".
 * 3. Downloads ghcr.io/<owner>/ps5-<variant>-disk:<tag> (the zstd disk
 *    image of the images workflow) and writes the image's ps5root
 *    partition onto that partition while it downloads (writer.c). The
 *    FAT partition, and with it cmdline.txt, is left alone.
 *
 * This erases the Linux install on the stick: users, home directories,
 * everything. On the next boot it starts like a freshly flashed stick. */
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/disk.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <unistd.h>

#include "ext4.h"
#include "http.h"
#include "writer.h"

#define CONFIG "ps5-reinstall.txt"
/* The image a run is installing, saved before it writes. After a failed
 * run the root no longer says which image it had, so a run after it
 * takes it from here. */
#define LAST "ps5-reinstall.last"

int sceKernelSendNotificationRequest(int, void *, size_t, int);
int sceSystemServicePowerTick(void);

static void notify(const char *fmt, ...) {
  struct {
    char pad[45];
    char msg[3075];
  } req;
  va_list ap;
  memset(&req, 0, sizeof(req));
  va_start(ap, fmt);
  vsnprintf(req.msg, sizeof(req.msg), fmt, ap);
  va_end(ap);
  printf("%s\n", req.msg);
  sceKernelSendNotificationRequest(0, &req, sizeof(req), 0);
}

/* The same places ps5-linux-loader looks for bzImage. */
static const char *fat_dir(void) {
  static const char *dirs[] = {
      "/mnt/usb0/",           "/mnt/usb1/",           "/mnt/usb2/",
      "/mnt/usb3/",           "/mnt/usb0/PS5/Linux/", "/mnt/usb1/PS5/Linux/",
      "/mnt/usb2/PS5/Linux/", "/mnt/usb3/PS5/Linux/"};
  char p[64];
  struct stat st;
  for (size_t i = 0; i < sizeof(dirs) / sizeof(dirs[0]); i++) {
    snprintf(p, sizeof(p), "%sbzImage", dirs[i]);
    if (!stat(p, &st))
      return dirs[i];
  }
  return NULL;
}

/* First line of dir/name that is not empty or a comment. */
static int read_config(const char *dir, const char *name, char *ref,
                       size_t n) {
  char p[96], line[512];
  snprintf(p, sizeof(p), "%s%s", dir, name);
  FILE *f = fopen(p, "r");
  if (!f)
    return -1;
  ref[0] = 0;
  while (!ref[0] && fgets(line, sizeof(line), f)) {
    char *s = line, *e;
    while (*s == ' ' || *s == '\t')
      s++;
    for (e = s; *e && *e != '\r' && *e != '\n' && *e != ' ' && *e != '#'; e++)
      ;
    *e = 0;
    if (*s && *s != '#')
      snprintf(ref, n, "%s", s);
  }
  fclose(f);
  return ref[0] ? 0 : -1;
}

static void save_last(const char *dir, const char *ref) {
  char p[96];
  snprintf(p, sizeof(p), "%s%s", dir, LAST);
  FILE *f = fopen(p, "w");
  if (!f ||
      fprintf(f, "# ps5-bootc-reinstall: the image it installs here\n%s\n",
              ref) < 0 ||
      fflush(f) || fsync(fileno(f)))
    printf("cannot save %s: %s\n", p, strerror(errno));
  if (f)
    fclose(f);
}

/* The partition labelled ps5root. Only daNpM nodes are ever opened. */
static int find_root(char *path, size_t n, uint64_t *size) {
  int found = 0;
  for (int d = 0; d < 16; d++)
    for (int p = 1; p <= 8; p++) {
      char dev[32];
      uint8_t sb[4096];
      off_t media = 0;
      unsigned sector = 0;
      struct stat st;
      snprintf(dev, sizeof(dev), "/dev/da%dp%d", d, p);
      if (stat(dev, &st))
        continue;
      int fd = open(dev, O_RDONLY);
      if (fd < 0)
        continue;
      int ok = pread(fd, sb, sizeof(sb), 0) == (ssize_t)sizeof(sb) &&
               !ioctl(fd, DIOCGMEDIASIZE, &media) &&
               !ioctl(fd, DIOCGSECTORSIZE, &sector);
      close(fd);
      if (!ok || sb[1024 + 0x38] != 0x53 || sb[1024 + 0x39] != 0xEF ||
          strncmp((char *)sb + 1024 + 0x78, "ps5root", 16))
        continue;
      if (sector != 512) {
        notify("%s: sector size %u, expected 512", dev, sector);
        continue;
      }
      printf("found %s, %lld MiB\n", dev, (long long)media >> 20);
      if (found++)
        return -2;
      snprintf(path, n, "%s", dev);
      *size = media;
    }
  return found ? 0 : -1;
}

/* "value" of "key": "value" (or a number) after from in json. */
static int json_str(const char *json, const char *from, const char *key,
                    char *out, size_t n) {
  char k[64];
  snprintf(k, sizeof(k), "\"%s\"", key);
  const char *p = strstr(from ? from : json, k);
  if (!p)
    return -1;
  p += strlen(k);
  while (*p == ' ' || *p == ':' || *p == '\n' || *p == '\t')
    p++;
  if (*p == '"')
    p++;
  size_t i = 0;
  while (p[i] && p[i] != '"' && p[i] != ',' && p[i] != '}' && i + 1 < n)
    out[i] = p[i], i++;
  out[i] = 0;
  return i ? 0 : -1;
}

/* An anonymous pull token for repo, as "Bearer <token>" into auth. */
static int get_token(const char *repo, char *auth, size_t n, char *err,
                     size_t errlen) {
  static char url[512], json[16384];
  snprintf(url, sizeof(url),
           "https://ghcr.io/token?scope=repository:%s:pull&service=ghcr.io",
           repo);
  if (http_get_small(url, NULL, NULL, json, sizeof(json), err, errlen))
    return -1;
  if (json_str(json, NULL, "token", auth + 7, n - 7)) {
    snprintf(err, errlen, "no token in the answer of ghcr.io");
    return -1;
  }
  memcpy(auth, "Bearer ", 7);
  return 0;
}

/* Attempts in a row that may bring no new data before the download
 * gives up. One that does resets the count. */
#define RETRIES 5

static int run(void) {
  static char ref[512], repo[256], tag[128], url[1024], auth[4096];
  static char json[16384], digest[80], num[32], title[128], err[512];
  static char dev[32];
  static uint8_t buf[256 * 1024];
  uint64_t target_size = 0, blob_size, len;

  int r = find_root(dev, sizeof(dev), &target_size);
  if (r == -1) {
    notify("ps5-bootc reinstall: no partition labelled ps5root found");
    return 1;
  }
  if (r == -2) {
    notify("ps5-bootc reinstall: more than one ps5root partition, "
           "unplug all sticks but one");
    return 1;
  }

  const char *dir = fat_dir();
  if (dir && !read_config(dir, CONFIG, ref, sizeof(ref))) {
    printf("image from %s%s: %s\n", dir, CONFIG, ref);
  } else {
    int fd = open(dev, O_RDONLY);
    if (fd < 0)
      snprintf(err, sizeof(err), "%s", strerror(errno));
    if (fd >= 0 && !ext4_image_ref(fd, ref, sizeof(ref), err, sizeof(err))) {
      printf("image of the install on %s: %s\n", dev, ref);
    } else if (dir && !read_config(dir, LAST, ref, sizeof(ref))) {
      printf("%s does not say which image it has (%s), probably after a "
             "failed run; image of that run, from %s%s: %s\n",
             dev, err, dir, LAST, ref);
    } else {
      notify("ps5-bootc reinstall: cannot tell which image %s has (%s). "
             "Name one in %s on the FAT partition, e.g. "
             "ghcr.io/eseiker/ps5-bazzite:latest",
             dev, err, CONFIG);
      return 1;
    }
    if (fd >= 0)
      close(fd);
  }

  /* ghcr.io/<owner>/<name>[:tag] -> repo <owner>/<name>-disk, tag */
  if (strncmp(ref, "ghcr.io/", 8)) {
    notify("ps5-bootc reinstall: only ghcr.io images are supported: %s", ref);
    return 1;
  }
  snprintf(repo, sizeof(repo), "%s", ref + 8);
  char *colon = strrchr(repo, ':');
  snprintf(tag, sizeof(tag), "%s", colon ? colon + 1 : "latest");
  if (colon)
    *colon = 0;
  size_t rl = strlen(repo);
  if (rl < 5 || strcmp(repo + rl - 5, "-disk"))
    strncat(repo, "-disk", sizeof(repo) - rl - 1);

  if (http_init()) {
    notify("ps5-bootc reinstall: network init failed");
    return 1;
  }
  if (get_token(repo, auth, sizeof(auth), err, sizeof(err))) {
    notify("ps5-bootc reinstall: no registry token: %s", err);
    return 1;
  }

  snprintf(url, sizeof(url), "https://ghcr.io/v2/%s/manifests/%s", repo, tag);
  if (http_get_small(url, auth, "application/vnd.oci.image.manifest.v1+json",
                     json, sizeof(json), err, sizeof(err))) {
    notify("ps5-bootc reinstall: ghcr.io/%s:%s: %s", repo, tag, err);
    return 1;
  }
  const char *layers = strstr(json, "\"layers\"");
  if (!layers || json_str(json, layers, "digest", digest, sizeof(digest)) ||
      json_str(json, layers, "size", num, sizeof(num))) {
    notify("ps5-bootc reinstall: ghcr.io/%s:%s is not a disk image", repo,
           tag);
    return 1;
  }
  blob_size = strtoull(num, NULL, 10);
  if (json_str(json, layers, "org.opencontainers.image.title", title,
               sizeof(title)))
    snprintf(title, sizeof(title), "%s:%s", repo, tag);

  if (dir)
    save_last(dir, ref);
  int fd = open(dev, O_RDWR);
  if (fd < 0) {
    notify("ps5-bootc reinstall: cannot open %s for writing: %s", dev,
           strerror(errno));
    return 1;
  }
  struct writer *w = writer_new(fd, target_size, digest, blob_size);
  if (!w) {
    notify("ps5-bootc reinstall: out of memory");
    return 1;
  }

  snprintf(url, sizeof(url), "https://ghcr.io/v2/%s/blobs/%s", repo, digest);
  int req = http_get(url, auth, NULL, 0, &len, err, sizeof(err));
  if (req < 0) {
    notify("ps5-bootc reinstall: download failed: %s", err);
    return 1;
  }
  notify("ps5-bootc reinstall: installing %s (%llu MiB download) to %s. "
         "Keep the PS5 on.",
         title, (unsigned long long)(blob_size >> 20), dev);

  /* A connection that breaks off is picked up where it stopped, with a
   * new token and a Range request: the decompressor and the sha256 just
   * go on with the bytes that follow. */
  int step = 0, rc = 0, tries = 0;
  uint64_t last = 0;
  for (;;) {
    const char *why = err;
    char reason[256];
    if (req >= 0) {
      while ((r = http_read(req, buf, sizeof(buf))) > 0) {
        if ((rc = writer_feed(w, buf, r)))
          break;
        int pct = (int)(writer_fed(w) * 100 / blob_size);
        if (pct / 5 > step) {
          step = pct / 5;
          sceSystemServicePowerTick();
          if (step % 4 == 0)
            notify("ps5-bootc reinstall: %d%%", pct);
          else
            printf("%d%% (%llu MiB written)\n", pct,
                   (unsigned long long)(writer_written(w) >> 20));
        }
      }
      http_close(req);
      if (rc || writer_fed(w) >= blob_size)
        break;
      why = http_strerror(r ? r : HTTP_ERR_CLOSED, reason, sizeof(reason));
    }
    uint64_t at = writer_fed(w);
    if (at > last)
      last = at, tries = 0;
    if (++tries > RETRIES) {
      notify("ps5-bootc reinstall: download broke off at %llu MiB: %s",
             (unsigned long long)(at >> 20), why);
      break;
    }
    notify("ps5-bootc reinstall: connection lost at %llu MiB (%s), "
           "resuming",
           (unsigned long long)(at >> 20), why);
    sleep(5 * tries);
    sceSystemServicePowerTick();
    req = get_token(repo, auth, sizeof(auth), err, sizeof(err))
              ? -1
              : http_get(url, auth, NULL, at, &len, err, sizeof(err));
  }
  if (!rc)
    rc = writer_finish(w);
  if (rc)
    notify("ps5-bootc reinstall FAILED: %s. The stick will not boot; "
           "run this payload again.",
           writer_error(w));
  else
    notify("ps5-bootc reinstall: done, %s is installed. Start "
           "ps5-linux-loader to boot it.",
           title);
  writer_free(w);
  close(fd);
  return rc ? 1 : 0;
}

int main(void) {
  int rc = run();
  http_fini();
  return rc;
}
