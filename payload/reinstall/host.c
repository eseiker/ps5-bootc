/* Host build of the writer and the ext4 reader for
 * tests/reinstall-test.sh:
 *   host <blob> <target> <sha256:digest>   feeds the blob in uneven
 *                                          chunks, like the network does,
 *                                          or in CHUNK-byte ones
 *   host --ref <ext4 image>                prints the image it follows */
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#include "ext4.h"
#include "writer.h"

int main(int argc, char **argv) {
  if (argc == 3 && !strcmp(argv[1], "--ref")) {
    char ref[512], err[256];
    int fd = open(argv[2], O_RDONLY);
    if (fd < 0 || ext4_image_ref(fd, ref, sizeof(ref), err, sizeof(err))) {
      printf("error: %s\n", fd < 0 ? "open" : err);
      return 1;
    }
    printf("%s\n", ref);
    return 0;
  }
  if (argc != 4)
    return 2;
  FILE *in = fopen(argv[1], "rb");
  int fd = open(argv[2], O_RDWR);
  struct stat bs, ts;
  if (!in || fd < 0 || stat(argv[1], &bs) || fstat(fd, &ts))
    return 2;
  struct writer *w = writer_new(fd, ts.st_size, argv[3], bs.st_size);
  static char buf[1 << 20];
  size_t fixed = getenv("CHUNK") ? strtoul(getenv("CHUNK"), NULL, 10) : 0;
  size_t n, chunk = fixed ? fixed : 1;
  int rc = 0;
  while (!rc && (n = fread(buf, 1, chunk, in)) > 0) {
    rc = writer_feed(w, buf, n);
    if (!fixed)
      chunk = chunk * 7 % 100000 + 1;
  }
  if (!rc)
    rc = writer_finish(w);
  if (rc)
    printf("error: %s\n", writer_error(w));
  else
    printf("ok: %llu bytes written\n", (unsigned long long)writer_written(w));
  writer_free(w);
  return rc ? 1 : 0;
}
