#pragma once
#include <stddef.h>
#include <stdint.h>

int http_init(void);
void http_fini(void);
/* GET url. auth: value of the Authorization header or NULL; accept:
 * Accept header or NULL. Follows redirects itself and drops auth on
 * them, as registry clients do: the blob storage behind ghcr.io rejects
 * a bearer token. Returns a request id (read it with http_read, free it
 * with http_close) or -1 with a message in err. */
int http_get(const char *url, const char *auth, const char *accept,
             uint64_t from, uint64_t *length, char *err, size_t errlen);
/* from > 0: only the bytes from there on (Range), for resuming a
 * download; the server must answer 206 from exactly there. length is
 * then what is left. */
/* Returns bytes read, 0 at the end, negative on error (http_strerror). */
int http_read(int req, void *buf, size_t n);
void http_close(int req);
#define HTTP_ERR_CLOSED (-0x10001) /* stream ended before the body did */
#define HTTP_ERR_CHUNK (-0x10002)
/* Why http_read failed, into buf. */
const char *http_strerror(int r, char *buf, size_t n);
/* GET a small response (JSON) into buf, NUL-terminated. */
int http_get_small(const char *url, const char *auth, const char *accept,
                   char *buf, size_t n, char *err, size_t errlen);
