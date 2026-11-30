/* Host build of the data-boot payload's download for
 * tests/reinstall-net-test.sh:
 *   host-net <image>   finds the disk image of <image> on ghcr.io
 *                      (registry.c), reads the boot files out of the
 *                      start of its blob and prints name and size of
 *                      each, then how much it downloaded */
#include <stdio.h>
#include <string.h>

#include "bootfiles.h"
#include "http.h"
#include "registry.h"

int main(int argc, char **argv) {
  static const char *names[] = {"bzImage", "initrd.img", "install.img",
                                "cmdline.txt", "vram.txt"};
  static struct disk_blob blob;
  static unsigned char buf[256 * 1024];
  char err[512];
  uint64_t len;
  if (argc != 2)
    return 2;
  if (http_init() || disk_blob_find(argv[1], &blob, err, sizeof(err))) {
    fprintf(stderr, "error: %s\n", err);
    return 1;
  }
  printf("%s, %llu bytes\n", blob.title, (unsigned long long)blob.size);
  struct bootfiles *b = bootfiles_new();
  int req = http_get(blob.url, blob.auth, NULL, 0, &len, err, sizeof(err));
  if (!b || req < 0) {
    fprintf(stderr, "error: %s\n", err);
    return 1;
  }
  int r = 0, n;
  while (!r && (n = http_read(req, buf, sizeof(buf))) > 0)
    r = bootfiles_feed(b, buf, n);
  http_close(req);
  if (r != 1) {
    fprintf(stderr, "error: %s\n", r ? bootfiles_error(b) : "download ended");
    return 1;
  }
  for (size_t i = 0; i < sizeof(names) / sizeof(names[0]); i++) {
    size_t size;
    const unsigned char *d = bootfiles_get(b, names[i], &size);
    if (d)
      printf("%s %zu %.4s\n", names[i], size,
             size > 0x206 && !strcmp(names[i], "bzImage") ? (const char *)d + 0x202 : "-");
  }
  printf("downloaded %llu bytes\n", (unsigned long long)bootfiles_fed(b));
  bootfiles_free(b);
  http_fini();
  return 0;
}
