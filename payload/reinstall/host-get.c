/* Host build of http.c for tests/reinstall-net-test.sh:
 *   host-get <url> [authorization] [accept] [max bytes] [from byte]
 * writes the body to stdout, errors to stderr. */
#include <stdio.h>
#include <stdlib.h>

#include "http.h"

int main(int argc, char **argv) {
  if (argc < 2 || argc > 6)
    return 2;
  const char *auth = argc > 2 && *argv[2] ? argv[2] : NULL;
  const char *accept = argc > 3 && *argv[3] ? argv[3] : NULL;
  unsigned long long max = argc > 4 ? strtoull(argv[4], NULL, 10) : 0, got = 0;
  char err[512];
  static char buf[256 * 1024];
  uint64_t len;
  int r = -1;
  if (http_init()) {
    fprintf(stderr, "error: TLS init failed\n");
    return 1;
  }
  unsigned long long from = argc > 5 ? strtoull(argv[5], NULL, 10) : 0;
  int req = http_get(argv[1], auth, accept, from, &len, err, sizeof(err));
  if (req < 0) {
    fprintf(stderr, "error: %s\n", err);
    http_fini();
    return 1;
  }
  fprintf(stderr, "length %llu\n", (unsigned long long)len);
  while ((!max || got < max) && (r = http_read(req, buf, sizeof(buf))) > 0) {
    fwrite(buf, 1, r, stdout);
    got += r;
  }
  http_close(req);
  http_fini();
  if (r < 0 && (!max || got < max)) {
    fprintf(stderr, "error: read failed after %llu bytes (-0x%x)\n", got, -r);
    return 1;
  }
  return 0;
}
