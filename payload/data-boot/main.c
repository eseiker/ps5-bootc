/* ps5-bootc data-boot: puts the files ps5-linux-loader starts (bzImage,
 * initrd.img, cmdline.txt and the optional vram.txt, path-override.txt)
 * into /data/ps5-linux/ on the console's own storage. The ps5-bootc
 * build of the loader looks there when no stick has them, so with the
 * root on the M.2 SSD Linux starts without a stick.
 *
 * With a Linux stick in, it copies them from the stick's FAT partition,
 * after ps5-m2-install install put the root on the SSD. It only copies
 * when cmdline.txt names the root with ps5boot.root=: without it
 * stage-1 would look for the stick's root. A stick with the files still
 * wins over /data/ps5-linux/.
 *
 * Without a stick it installs to the SSD with nothing but the PS5:
 * /data/ps5-linux/ps5-install.txt names the image (image=ghcr.io/...).
 * From the start of that image's disk image on ghcr.io it takes the
 * kernel, the installer initramfs (stage-1 with stage1/installer) and
 * cmdline.txt, and writes them there, with the settings for the
 * installer in front of the initramfs. The loader then starts the
 * installer, which installs the image over the network and boots it.
 * Run again later, it brings the kernel and stage-1 up to date. */
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include "bootfiles.h"
#include "http.h"
#include "registry.h"

#define DEST "/data/ps5-linux/"
#define INSTALL_CONF DEST "ps5-install.txt"
#define ROOT_ARG "ps5boot.root=LABEL=ps5root-m2"

int sceKernelSendNotificationRequest(int, void *, size_t, int);
int sceSystemServicePowerTick(void);
int sceRegMgrGetInt(long, int *);
int sceRegMgrGetStr(long, char *, int);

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

/* Copies dir/name to DEST name through a temporary file. Returns 1 when
 * the source does not exist, -1 on an error. */
static int copy(const char *dir, const char *name) {
  char src[128], tmp[128], dst[128];
  static char buf[1 << 20];
  snprintf(src, sizeof(src), "%s%s", dir, name);
  snprintf(dst, sizeof(dst), DEST "%s", name);
  snprintf(tmp, sizeof(tmp), DEST "%s.new", name);
  int in = open(src, O_RDONLY);
  if (in < 0)
    return errno == ENOENT ? 1 : -1;
  int out = open(tmp, O_WRONLY | O_CREAT | O_TRUNC, 0644);
  if (out < 0) {
    close(in);
    return -1;
  }
  ssize_t n;
  int rc = 0;
  while ((n = read(in, buf, sizeof(buf))) > 0)
    if (write(out, buf, n) != n) {
      rc = -1;
      break;
    }
  if (n < 0 || fsync(out))
    rc = -1;
  close(in);
  close(out);
  if (!rc && rename(tmp, dst))
    rc = -1;
  if (rc)
    unlink(tmp);
  return rc;
}

static int from_stick(const char *dir) {
  char p[128], line[4096] = "";
  snprintf(p, sizeof(p), "%scmdline.txt", dir);
  FILE *f = fopen(p, "r");
  if (!f || !fgets(line, sizeof(line), f)) {
    notify("ps5-bootc data-boot: cannot read %s", p);
    return 1;
  }
  fclose(f);
  if (!strstr(line, "ps5boot.root=")) {
    notify("ps5-bootc data-boot: %s has no ps5boot.root=, so stage-1 would "
           "look for the root on the stick. Install to the M.2 SSD first "
           "(sudo ps5-m2-install install on Linux).",
           p);
    return 1;
  }
  if (mkdir(DEST, 0755) && errno != EEXIST) {
    notify("ps5-bootc data-boot: cannot create " DEST ": %s", strerror(errno));
    return 1;
  }
  static const char *files[] = {"bzImage", "initrd.img", "cmdline.txt",
                                "vram.txt", "path-override.txt"};
  for (size_t i = 0; i < sizeof(files) / sizeof(files[0]); i++) {
    int r = copy(dir, files[i]);
    if (r < 0 || (r > 0 && i < 3)) {
      notify("ps5-bootc data-boot: cannot copy %s%s: %s", dir, files[i],
             r > 0 ? "missing" : strerror(errno));
      return 1;
    }
    if (!r)
      printf("copied %s%s to " DEST "\n", dir, files[i]);
  }
  notify("ps5-bootc data-boot: copied the boot files from %s to " DEST
         ". Without a stick, ps5-linux-loader now starts Linux from there.",
         dir);
  return 0;
}

/* Writes the n parts as DEST name, through a temporary file. */
struct part {
  const void *data;
  size_t size;
};
static int write_parts(const char *name, const struct part *parts, int n,
                       mode_t mode) {
  char tmp[128], dst[128];
  snprintf(dst, sizeof(dst), DEST "%s", name);
  snprintf(tmp, sizeof(tmp), DEST "%s.new", name);
  int fd = open(tmp, O_WRONLY | O_CREAT | O_TRUNC, mode);
  if (fd < 0)
    return -1;
  int rc = 0;
  for (int i = 0; i < n && !rc; i++) {
    const char *p = parts[i].data;
    size_t left = parts[i].size;
    while (left) {
      ssize_t w = write(fd, p, left);
      if (w <= 0) {
        rc = -1;
        break;
      }
      p += w;
      left -= w;
    }
  }
  if (fsync(fd))
    rc = -1;
  close(fd);
  if (!rc && rename(tmp, dst))
    rc = -1;
  if (rc)
    unlink(tmp);
  return rc;
}

/* A newc cpio archive with one file, as the kernel unpacks in front of
 * the initramfs. Returns its size, 0 if it does not fit. */
static size_t cpio_one(char *out, size_t cap, const char *name,
                       const char *data, size_t size) {
  size_t n = 0, nl = strlen(name) + 1;
  const char *names[2] = {name, "TRAILER!!!"};
  for (int i = 0; i < 2; i++) {
    size_t len = i ? 0 : size;
    nl = strlen(names[i]) + 1;
    if (n + 110 + nl + len + 8 > cap)
      return 0;
    n += sprintf(out + n,
                 "070701%08X%08X%08X%08X%08X%08X%08X%08X%08X%08X%08X%08X%08X",
                 i ? 0 : 1, i ? 0 : 0100600, 0, 0, 1, 0, (unsigned)len, 0, 0,
                 0, 0, (unsigned)nl, 0);
    memcpy(out + n, names[i], nl);
    n += nl;
    while (n % 4)
      out[n++] = 0;
    memcpy(out + n, data, len);
    n += len;
    while (n % 4)
      out[n++] = 0;
  }
  return n;
}

/* key=value lines of ps5-install.txt, without comments, CRs and empty
 * lines, into conf; the value of image= into image. */
static int read_install_conf(char *conf, size_t cap, char *image, size_t n) {
  char line[1024];
  size_t used = 0;
  FILE *f = fopen(INSTALL_CONF, "r");
  if (!f)
    return -1;
  conf[0] = image[0] = 0;
  while (fgets(line, sizeof(line), f)) {
    line[strcspn(line, "\r\n")] = 0;
    char *s = line;
    while (*s == ' ' || *s == '\t')
      s++;
    if (!*s || *s == '#' || !strchr(s, '='))
      continue;
    if (!strncmp(s, "image=", 6))
      snprintf(image, n, "%s", s + 6);
    used += snprintf(conf + used, cap > used ? cap - used : 0, "%s\n", s);
  }
  fclose(f);
  return used < cap && image[0] ? 0 : -1;
}

/* The Wi-Fi network PS5 OS joins, so that the installer can join it
 * too: SSID and passphrase of a connection profile, from the registry.
 * Key IDs as ps5-payload-dev/regdump lists them: profiles 1 to 10, the
 * one in use first. Appends wifi_ssid= and wifi_psk= to conf, unless
 * ps5-install.txt sets wifi_ssid= (and wifi_psk=) itself. The SSID goes
 * into ssid. */
#define NET_PROFILE(n, base) ((long)((n) - 1) * 0x10000 + (base))
#define NET_COMMON_current_profile 0x14190B00L
#define NET_device 0x143C0200L    /* 0 ethernet, 1 Wi-Fi */
#define NET_WIFI_ssid 0x143C4001L /* 33 bytes */
#define NET_WIFI_wpa_key2 0x143C4006L /* 260 bytes */

static void add_wifi(char *conf, size_t cap, char *ssid, size_t n) {
  char s[33], psk[260];
  int cur = 0;
  const char *set = !strncmp(conf, "wifi_ssid=", 10)
                        ? conf
                        : strstr(conf, "\nwifi_ssid=");
  ssid[0] = 0;
  if (set) {
    set = strchr(set, '=') + 1;
    snprintf(ssid, n, "%.*s", (int)strcspn(set, "\n"), set);
    return;
  }
  if (sceRegMgrGetInt(NET_COMMON_current_profile, &cur))
    cur = 0;
  for (int i = 0; i <= 10; i++) {
    int p = i ? i : cur, dev = 0;
    if (p < 1 || p > 10 || (i && p == cur))
      continue;
    memset(s, 0, sizeof(s));
    memset(psk, 0, sizeof(psk));
    if (sceRegMgrGetInt(NET_PROFILE(p, NET_device), &dev) || dev != 1 ||
        sceRegMgrGetStr(NET_PROFILE(p, NET_WIFI_ssid), s, sizeof(s)) ||
        sceRegMgrGetStr(NET_PROFILE(p, NET_WIFI_wpa_key2), psk, sizeof(psk)))
      continue;
    s[sizeof(s) - 1] = psk[sizeof(psk) - 1] = 0;
    if (!s[0] || strpbrk(s, "\r\n") || strpbrk(psk, "\r\n"))
      continue;
    size_t used = strlen(conf);
    int w = snprintf(conf + used, cap - used, "wifi_ssid=%s\nwifi_psk=%s\n",
                     s, psk);
    if (w < 0 || (size_t)w >= cap - used) {
      conf[used] = 0;
      return;
    }
    snprintf(ssid, n, "%s", s);
    return;
  }
}

/* Reads the boot files out of the start of the disk image. */
static struct bootfiles *fetch_bootfiles(struct disk_blob *blob) {
  static uint8_t buf[256 * 1024];
  static char err[512];
  for (int attempt = 1; attempt <= 3; attempt++) {
    struct bootfiles *b = bootfiles_new();
    uint64_t len;
    if (!b) {
      notify("ps5-bootc data-boot: out of memory");
      return NULL;
    }
    int req = attempt == 1 || !disk_blob_token(blob, err, sizeof(err))
                  ? http_get(blob->url, blob->auth, NULL, 0, &len, err,
                             sizeof(err))
                  : -1;
    int r = 0, n = 0;
    if (req >= 0) {
      while (!r && (n = http_read(req, buf, sizeof(buf))) > 0)
        r = bootfiles_feed(b, buf, n);
      http_close(req);
      if (r == 1)
        return b;
      if (r < 0) {
        notify("ps5-bootc data-boot: %s: %s", blob->title,
               bootfiles_error(b));
        bootfiles_free(b);
        return NULL;
      }
      http_strerror(n ? n : HTTP_ERR_CLOSED, err, sizeof(err));
    }
    bootfiles_free(b);
    notify("ps5-bootc data-boot: download failed (%s), attempt %d of 3", err,
           attempt);
    sceSystemServicePowerTick();
    sleep(5);
  }
  return NULL;
}

static int from_network(void) {
  static char conf[8192], image[512], err[512], cpio[16384], line[4096];
  static char ssid[33];
  static struct disk_blob blob;
  if (read_install_conf(conf, sizeof(conf) - 64, image, sizeof(image))) {
    notify("ps5-bootc data-boot: no Linux stick, and no image= in " INSTALL_CONF
           ". To install to the M.2 SSD with nothing but the PS5, put a line "
           "such as image=ghcr.io/eseiker/ps5-bazzite:latest there (over "
           "FTP) and run this again.");
    return 1;
  }
  if (http_init()) {
    notify("ps5-bootc data-boot: network init failed");
    return 1;
  }
  if (disk_blob_find(image, &blob, err, sizeof(err))) {
    notify("ps5-bootc data-boot: %s", err);
    return 1;
  }
  notify("ps5-bootc data-boot: getting the boot files of %s", blob.title);
  struct bootfiles *b = fetch_bootfiles(&blob);
  if (!b)
    return 1;

  size_t kernel_size, inst_size, cmd_size = 0, vram_size = 0;
  const uint8_t *kernel = bootfiles_get(b, "bzImage", &kernel_size);
  const uint8_t *inst = bootfiles_get(b, "install.img", &inst_size);
  const uint8_t *cmd = bootfiles_get(b, "cmdline.txt", &cmd_size);
  const uint8_t *vram = bootfiles_get(b, "vram.txt", &vram_size);
  static const uint8_t zstd_magic[4] = {0x28, 0xb5, 0x2f, 0xfd};
  if (!kernel || kernel_size < 0x210 || memcmp(kernel + 0x202, "HdrS", 4)) {
    notify("ps5-bootc data-boot: %s has no kernel on its FAT partition",
           blob.title);
    goto fail;
  }
  if (!inst || inst_size < 4 || memcmp(inst, zstd_magic, 4)) {
    notify("ps5-bootc data-boot: %s has no installer (install.img) yet; "
           "try a newer build",
           blob.title);
    goto fail;
  }

  if (mkdir(DEST, 0755) && errno != EEXIST) {
    notify("ps5-bootc data-boot: cannot create " DEST ": %s", strerror(errno));
    goto fail;
  }
  /* The installer's settings, the Wi-Fi PS5 OS uses, and the time: Linux
   * has no clock on the PS5 before the network, and TLS needs one. */
  add_wifi(conf, sizeof(conf) - 64, ssid, sizeof(ssid));
  size_t cl = strlen(conf);
  snprintf(conf + cl, sizeof(conf) - cl, "time=%lld\n", (long long)time(NULL));
  size_t cpio_size = cpio_one(cpio, sizeof(cpio), "ps5-install.conf", conf,
                              strlen(conf));
  struct part initrd[2] = {{cpio, cpio_size}, {inst, inst_size}};
  struct part bz = {kernel, kernel_size};
  if (!cpio_size || write_parts("bzImage", &bz, 1, 0644) ||
      write_parts("initrd.img", initrd, 2, 0600)) {
    notify("ps5-bootc data-boot: cannot write to " DEST ": %s",
           strerror(errno));
    goto fail;
  }

  /* cmdline.txt: one already there may carry the user's own arguments;
   * it only has to name the SSD's root. */
  FILE *f = fopen(DEST "cmdline.txt", "r");
  int have = f && fgets(line, sizeof(line), f);
  if (f)
    fclose(f);
  if (!have) {
    size_t n = cmd && cmd_size < sizeof(line) ? cmd_size : 0;
    memcpy(line, cmd, n);
    line[n] = 0;
  }
  line[strcspn(line, "\r\n")] = 0;
  if (!strstr(line, "ps5boot.root=")) {
    size_t n = strlen(line);
    snprintf(line + n, sizeof(line) - n, "%s" ROOT_ARG, n ? " " : "");
  }
  strncat(line, "\n", sizeof(line) - strlen(line) - 1);
  struct part cl_part = {line, strlen(line)};
  struct stat st;
  struct part vr = {vram, vram_size};
  if (write_parts("cmdline.txt", &cl_part, 1, 0644) ||
      (vram && stat(DEST "vram.txt", &st) &&
       write_parts("vram.txt", &vr, 1, 0644))) {
    notify("ps5-bootc data-boot: cannot write to " DEST ": %s",
           strerror(errno));
    goto fail;
  }
  bootfiles_free(b);
  notify("ps5-bootc data-boot: the boot files of %s are in " DEST
         ". Start ps5-linux-loader with the ethernet cable in%s%s%s: if "
         "the M.2 SSD has no Linux yet, it ERASES the SSD and installs it, "
         "then boots it.",
         blob.title, ssid[0] ? " or in reach of the Wi-Fi " : "",
         ssid[0] ? ssid : "", ssid[0] ? " (from the PS5 settings)" : "");
  return 0;
fail:
  bootfiles_free(b);
  return 1;
}

int main(void) {
  const char *dir = fat_dir();
  int rc = dir ? from_stick(dir) : from_network();
  if (!dir)
    http_fini();
  return rc;
}
