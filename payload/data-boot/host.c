/* Host build of bootfiles.c for tests/data-boot-test.sh:
 *   host <blob> <dir>   feeds the blob in uneven chunks, like the
 *                       network does, writes the files it finds to dir
 *                       and prints how much of the blob it needed */
#include <stdio.h>
#include <stdlib.h>

#include "bootfiles.h"

int main(int argc, char **argv) {
  static const char *names[] = {"bzImage", "initrd.img", "install.img",
                                "cmdline.txt", "vram.txt"};
  if (argc != 3)
    return 2;
  FILE *in = fopen(argv[1], "rb");
  struct bootfiles *b = bootfiles_new();
  if (!in || !b)
    return 2;
  static char buf[1 << 20];
  size_t n, chunk = 1;
  int r = 0;
  while (!r && (n = fread(buf, 1, chunk, in)) > 0) {
    r = bootfiles_feed(b, buf, n);
    chunk = chunk * 7 % 100000 + 1;
  }
  if (r != 1) {
    printf("error: %s\n", r ? bootfiles_error(b) : "the blob ended first");
    return 1;
  }
  for (size_t i = 0; i < sizeof(names) / sizeof(names[0]); i++) {
    size_t size;
    const unsigned char *d = bootfiles_get(b, names[i], &size);
    if (!d)
      continue;
    char p[512];
    snprintf(p, sizeof(p), "%s/%s", argv[2], names[i]);
    FILE *o = fopen(p, "wb");
    if (!o || fwrite(d, 1, size, o) != size || fclose(o))
      return 2;
  }
  printf("ok: %llu bytes fed\n", (unsigned long long)bootfiles_fed(b));
  bootfiles_free(b);
  return 0;
}
