/* ps5-bootc data-boot: copies the files ps5-linux-loader starts (bzImage,
 * initrd.img, cmdline.txt and the optional vram.txt, path-override.txt)
 * from the Linux stick's FAT partition to /data/ps5-linux/ on the
 * console's own storage. The ps5-bootc build of the loader looks there
 * when no stick has them, so with the root on the M.2 SSD
 * (ps5-m2-install) Linux starts without a stick.
 *
 * It only copies when cmdline.txt names the root with ps5boot.root=:
 * without it stage-1 would look for the stick's root. A stick with the
 * files still wins over /data/ps5-linux/. */
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#define DEST "/data/ps5-linux/"

int sceKernelSendNotificationRequest(int, void *, size_t, int);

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

int main(void) {
  const char *dir = fat_dir();
  if (!dir) {
    notify("ps5-bootc data-boot: no Linux stick with bzImage found");
    return 1;
  }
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
