#include "registry.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "http.h"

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

/* An anonymous pull token for b->repo, as "Bearer <token>". */
int disk_blob_token(struct disk_blob *b, char *err, size_t errlen) {
  static char url[512], json[16384];
  snprintf(url, sizeof(url),
           "https://ghcr.io/token?scope=repository:%s:pull&service=ghcr.io",
           b->repo);
  if (http_get_small(url, NULL, NULL, json, sizeof(json), err, errlen))
    return -1;
  if (json_str(json, NULL, "token", b->auth + 7, sizeof(b->auth) - 7)) {
    snprintf(err, errlen, "no token in the answer of ghcr.io");
    return -1;
  }
  memcpy(b->auth, "Bearer ", 7);
  return 0;
}

int disk_blob_find(const char *ref, struct disk_blob *b, char *err,
                   size_t errlen) {
  static char url[1024], json[16384], num[32];
  memset(b, 0, sizeof(*b));
  /* ghcr.io/<owner>/<name>[:tag] -> repo <owner>/<name>-disk, tag */
  if (strncmp(ref, "ghcr.io/", 8)) {
    snprintf(err, errlen, "only ghcr.io images are supported: %s", ref);
    return -1;
  }
  snprintf(b->repo, sizeof(b->repo), "%s", ref + 8);
  char *colon = strrchr(b->repo, ':');
  snprintf(b->tag, sizeof(b->tag), "%s", colon ? colon + 1 : "latest");
  if (colon)
    *colon = 0;
  size_t rl = strlen(b->repo);
  if (rl < 5 || strcmp(b->repo + rl - 5, "-disk"))
    strncat(b->repo, "-disk", sizeof(b->repo) - rl - 1);

  char why[512];
  if (disk_blob_token(b, why, sizeof(why))) {
    snprintf(err, errlen, "no registry token: %s", why);
    return -1;
  }
  snprintf(url, sizeof(url), "https://ghcr.io/v2/%s/manifests/%s", b->repo,
           b->tag);
  if (http_get_small(url, b->auth,
                     "application/vnd.oci.image.manifest.v1+json", json,
                     sizeof(json), why, sizeof(why))) {
    snprintf(err, errlen, "ghcr.io/%s:%s: %s", b->repo, b->tag, why);
    return -1;
  }
  const char *layers = strstr(json, "\"layers\"");
  if (!layers ||
      json_str(json, layers, "digest", b->digest, sizeof(b->digest)) ||
      json_str(json, layers, "size", num, sizeof(num))) {
    snprintf(err, errlen, "ghcr.io/%s:%s is not a disk image", b->repo,
             b->tag);
    return -1;
  }
  b->size = strtoull(num, NULL, 10);
  if (json_str(json, layers, "org.opencontainers.image.title", b->title,
               sizeof(b->title)))
    snprintf(b->title, sizeof(b->title), "%s:%s", b->repo, b->tag);
  snprintf(b->url, sizeof(b->url), "https://ghcr.io/v2/%s/blobs/%s", b->repo,
           b->digest);
  return 0;
}
