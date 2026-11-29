/* HTTPS GET over plain sockets and Mbed TLS.
 *
 * Not libSceHttp2: PS5 OS's own TLS rejects every public certificate in
 * an elevated process, which a payload is (SCE_SSL_ERROR_UNKNOWN_CA,
 * 0x8095f00c), even with root certificates loaded into it. So the
 * certificates are checked here, against the Mozilla CA list that the
 * build embeds (CA_BUNDLE), as any HTTPS client does.
 *
 * HTTP/1.1, one request per connection (Connection: close), so the end
 * of a body is its length, its last chunk or the end of the stream. */
#include "http.h"

#include <errno.h>
#include <netdb.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>

#include <mbedtls/ctr_drbg.h>
#include <mbedtls/entropy.h>
#include <mbedtls/error.h>
#include <mbedtls/net_sockets.h>
#include <mbedtls/ssl.h>
#include <mbedtls/x509_crt.h>
#include <psa/crypto.h>

#define UA "ps5-bootc-reinstall/1"
#define TIMEOUT 60 /* seconds without data before a read fails */

#ifndef CA_BUNDLE
#error "build with -DCA_BUNDLE=\"<path to a PEM CA bundle>\""
#endif
/* The CA bundle, NUL-terminated as mbedtls_x509_crt_parse wants it. */
__asm__(".section .rodata\n"
        ".balign 16\n"
        "ca_bundle:\n"
        ".incbin \"" CA_BUNDLE "\"\n"
        ".byte 0\n"
        "ca_bundle_end:\n"
        ".previous\n");
extern const unsigned char ca_bundle[], ca_bundle_end[];

#ifdef __PROSPERO__
int sceNetInit(void);
int sceNetPoolCreate(const char *, int, int);
int sceNetPoolDestroy(int);
int sceNetResolverCreate(const char *, int, int);
int sceNetResolverStartNtoa(int, const char *, struct in_addr *, int, int,
                            int);
int sceNetResolverDestroy(int);
int sceRandomGetRandomNumber(void *, size_t);
static int pool = -1;

int mbedtls_hardware_poll(void *data, unsigned char *out, size_t n,
                          size_t *got) {
  (void)data;
  if (n > 64) /* the most sceRandomGetRandomNumber gives at once */
    n = 64;
  if (sceRandomGetRandomNumber(out, n))
    return -1;
  *got = n;
  return 0;
}
#else
int mbedtls_hardware_poll(void *data, unsigned char *out, size_t n,
                          size_t *got) {
  (void)data;
  if (n > 256)
    n = 256;
  if (getentropy(out, n))
    return -1;
  *got = n;
  return 0;
}
#endif

static mbedtls_entropy_context entropy;
static mbedtls_ctr_drbg_context drbg;
static mbedtls_x509_crt cas;
static mbedtls_ssl_config conf;
static int ready;
static int net_errno; /* errno of the last failed send or recv */

/* The one open request. */
static struct {
  int fd;
  mbedtls_ssl_context ssl;
  char head[16384];
  size_t have, pos;   /* body bytes read with the headers: head[pos, have) */
  int chunked;
  uint64_t left;      /* bytes left in the body or in this chunk */
  int known;          /* left is known: Content-Length or chunked */
  int done;
} c = {.fd = -1};

int http_init(void) {
#ifdef __PROSPERO__
  sceNetInit();
  if ((pool = sceNetPoolCreate("ps5-bootc", 64 * 1024, 0)) < 0)
    return -1;
#endif
  mbedtls_entropy_init(&entropy);
  mbedtls_ctr_drbg_init(&drbg);
  mbedtls_x509_crt_init(&cas);
  mbedtls_ssl_config_init(&conf);
  ready = 1;
  if (psa_crypto_init() != PSA_SUCCESS ||
      mbedtls_ctr_drbg_seed(&drbg, mbedtls_entropy_func, &entropy,
                            (const unsigned char *)UA, strlen(UA)) ||
      /* > 0: some certificates of the list could not be read; fine as
       * long as the rest could. */
      mbedtls_x509_crt_parse(&cas, ca_bundle, ca_bundle_end - ca_bundle) <
          0 ||
      mbedtls_ssl_config_defaults(&conf, MBEDTLS_SSL_IS_CLIENT,
                                  MBEDTLS_SSL_TRANSPORT_STREAM,
                                  MBEDTLS_SSL_PRESET_DEFAULT))
    return -1;
  mbedtls_ssl_conf_authmode(&conf, MBEDTLS_SSL_VERIFY_REQUIRED);
  mbedtls_ssl_conf_ca_chain(&conf, &cas, NULL);
  mbedtls_ssl_conf_rng(&conf, mbedtls_ctr_drbg_random, &drbg);
  return 0;
}

void http_close(int req) {
  (void)req;
  if (c.fd < 0)
    return;
  mbedtls_ssl_close_notify(&c.ssl);
  mbedtls_ssl_free(&c.ssl);
  close(c.fd);
  c.fd = -1;
}

void http_fini(void) {
  http_close(0);
  if (ready) {
    mbedtls_ssl_config_free(&conf);
    mbedtls_x509_crt_free(&cas);
    mbedtls_ctr_drbg_free(&drbg);
    mbedtls_entropy_free(&entropy);
    mbedtls_psa_crypto_free();
    ready = 0;
  }
#ifdef __PROSPERO__
  if (pool >= 0)
    sceNetPoolDestroy(pool);
  pool = -1;
#endif
}

/* A socket timeout (SO_RCVTIMEO, SO_SNDTIMEO) is EAGAIN. */
static int bio_send(void *ctx, const unsigned char *buf, size_t n) {
  ssize_t r = send(*(int *)ctx, buf, n, 0);
  if (r >= 0)
    return (int)r;
  net_errno = errno;
  return errno == EAGAIN || errno == EWOULDBLOCK ? MBEDTLS_ERR_SSL_TIMEOUT
                                                 : MBEDTLS_ERR_NET_SEND_FAILED;
}

static int bio_recv(void *ctx, unsigned char *buf, size_t n) {
  ssize_t r = recv(*(int *)ctx, buf, n, 0);
  if (r >= 0)
    return (int)r;
  net_errno = errno;
  return errno == EAGAIN || errno == EWOULDBLOCK ? MBEDTLS_ERR_SSL_TIMEOUT
                                                 : MBEDTLS_ERR_NET_RECV_FAILED;
}

const char *http_strerror(int r, char *buf, size_t n) {
  if (r == HTTP_ERR_CLOSED)
    snprintf(buf, n, "the server closed the connection early");
  else if (r == HTTP_ERR_CHUNK)
    snprintf(buf, n, "bad chunked encoding");
  else if (r == MBEDTLS_ERR_SSL_TIMEOUT)
    snprintf(buf, n, "no data for %d s", TIMEOUT);
  else if (r == MBEDTLS_ERR_NET_RECV_FAILED ||
           r == MBEDTLS_ERR_NET_SEND_FAILED)
    snprintf(buf, n, "network error: %s", strerror(net_errno));
  else {
    char msg[160];
    mbedtls_strerror(r, msg, sizeof(msg));
    snprintf(buf, n, "TLS: %s (-0x%04x)", msg, -r);
  }
  return buf;
}

static void tls_error(char *err, size_t errlen, const char *what, int rc) {
  char msg[200];
  size_t n = snprintf(err, errlen, "%s: %s", what,
                      http_strerror(rc, msg, sizeof(msg)));
  uint32_t flags = mbedtls_ssl_get_verify_result(&c.ssl);
  if (flags && flags != (uint32_t)-1 && n < errlen &&
      mbedtls_x509_crt_verify_info(msg, sizeof(msg), "", flags) > 0) {
    msg[strcspn(msg, "\n")] = 0;
    snprintf(err + n, errlen - n, ", certificate: %s", msg);
  }
}

static int tcp_connect(const char *host, int port, char *err, size_t errlen) {
  int fd = -1;
#ifdef __PROSPERO__
  struct sockaddr_in sa = {.sin_family = AF_INET, .sin_port = htons(port)};
  int rid = sceNetResolverCreate("ps5-bootc", pool, 0);
  int rc = rid < 0 ? rid
                   : sceNetResolverStartNtoa(rid, host, &sa.sin_addr,
                                             10 * 1000000, 3, 0);
  if (rid >= 0)
    sceNetResolverDestroy(rid);
  if (rc < 0) {
    snprintf(err, errlen, "cannot resolve %s (0x%x)", host, rc);
    return -1;
  }
  if ((fd = socket(AF_INET, SOCK_STREAM, 0)) < 0 ||
      connect(fd, (struct sockaddr *)&sa, sizeof(sa))) {
    snprintf(err, errlen, "cannot connect to %s: %s", host, strerror(errno));
    if (fd >= 0)
      close(fd);
    return -1;
  }
#else
  struct addrinfo hints = {.ai_socktype = SOCK_STREAM}, *ai, *a;
  char ps[8];
  snprintf(ps, sizeof(ps), "%d", port);
  int rc = getaddrinfo(host, ps, &hints, &ai);
  if (rc) {
    snprintf(err, errlen, "cannot resolve %s: %s", host, gai_strerror(rc));
    return -1;
  }
  for (a = ai; a; a = a->ai_next) {
    if ((fd = socket(a->ai_family, a->ai_socktype, a->ai_protocol)) < 0)
      continue;
    if (!connect(fd, a->ai_addr, a->ai_addrlen))
      break;
    close(fd);
    fd = -1;
  }
  freeaddrinfo(ai);
  if (fd < 0) {
    snprintf(err, errlen, "cannot connect to %s: %s", host, strerror(errno));
    return -1;
  }
#endif
  struct timeval tv = {.tv_sec = TIMEOUT};
  setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
  setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));
  return fd;
}

#ifndef __PROSPERO__
/* Host builds only, for tests behind a proxy: tunnel through
 * HTTPS_PROXY (http://host:port) with CONNECT. */
static int proxy_connect(const char *host, int port, char *err,
                         size_t errlen) {
  const char *p = getenv("HTTPS_PROXY");
  if (!p)
    p = getenv("https_proxy");
  if (!p || !*p)
    return tcp_connect(host, port, err, errlen);
  char ph[256];
  int pp = 80;
  if (!strncmp(p, "http://", 7))
    p += 7;
  snprintf(ph, sizeof(ph), "%s", p);
  ph[strcspn(ph, "/")] = 0;
  char *colon = strrchr(ph, ':');
  if (colon)
    *colon = 0, pp = atoi(colon + 1);
  int fd = tcp_connect(ph, pp, err, errlen);
  if (fd < 0)
    return -1;
  char req[512], resp[1024];
  int n = snprintf(req, sizeof(req), "CONNECT %s:%d HTTP/1.1\r\nHost: %s:%d\r\n\r\n",
                   host, port, host, port);
  size_t got = 0;
  if (send(fd, req, n, 0) != n)
    goto fail;
  while (got < sizeof(resp) - 1 && !strstr(resp, "\r\n\r\n")) {
    ssize_t r = recv(fd, resp + got, 1, 0); /* not past the headers */
    if (r <= 0)
      goto fail;
    resp[got += r] = 0;
  }
  if (strncmp(resp, "HTTP/1.1 200", 12) && strncmp(resp, "HTTP/1.0 200", 12))
    goto fail;
  return fd;
fail:
  snprintf(err, errlen, "proxy refused %s", host);
  close(fd);
  return -1;
}
#define tcp_connect proxy_connect
#endif

/* Body bytes: what came with the headers first, then the stream.
 * Returns bytes, 0 at the end of the stream, < 0 on error. */
static int raw_read(void *buf, size_t n) {
  if (c.pos < c.have) {
    if (n > c.have - c.pos)
      n = c.have - c.pos;
    memcpy(buf, c.head + c.pos, n);
    c.pos += n;
    return n;
  }
  for (;;) {
    int r = mbedtls_ssl_read(&c.ssl, buf, n);
    if (r == MBEDTLS_ERR_SSL_RECEIVED_NEW_SESSION_TICKET ||
        r == MBEDTLS_ERR_SSL_WANT_READ)
      continue;
    if (r == MBEDTLS_ERR_SSL_PEER_CLOSE_NOTIFY)
      return 0;
    return r;
  }
}

/* One CRLF-terminated line of a chunked body, without the CRLF. */
static int raw_line(char *line, size_t n) {
  size_t i = 0;
  for (;;) {
    char ch;
    int r = raw_read(&ch, 1);
    if (r <= 0)
      return -1;
    if (ch == '\n')
      break;
    if (ch != '\r' && i + 1 < n)
      line[i++] = ch;
  }
  line[i] = 0;
  return 0;
}

int http_read(int req, void *buf, size_t n) {
  (void)req;
  char line[64];
  if (c.done || !n || (c.known && !c.chunked && !c.left))
    return 0;
  if (c.chunked && !c.left) {
    if (raw_line(line, sizeof(line)))
      return HTTP_ERR_CHUNK;
    c.left = strtoull(line, NULL, 16);
    if (!c.left) { /* last chunk; trailers are not needed */
      c.done = 1;
      return 0;
    }
  }
  if (c.known && n > c.left)
    n = c.left;
  int r = raw_read(buf, n);
  if (r == 0 && c.known)
    return HTTP_ERR_CLOSED;
  if (r <= 0) {
    c.done = 1;
    return r;
  }
  if (c.known) {
    c.left -= r;
    if (!c.left && c.chunked && raw_line(line, sizeof(line)))
      return HTTP_ERR_CHUNK; /* the CRLF after the chunk */
    if (!c.left && !c.chunked)
      c.done = 1;
  }
  return r;
}

/* Value of header name in c.head (NUL-terminated headers), or NULL. */
static const char *header(const char *name) {
  size_t nl = strlen(name);
  for (const char *p = strchr(c.head, '\n'); p; p = strchr(p, '\n')) {
    p++;
    if (!strncasecmp(p, name, nl) && p[nl] == ':') {
      p += nl + 1;
      while (*p == ' ' || *p == '\t')
        p++;
      return p;
    }
  }
  return NULL;
}

/* One GET; the response's status, headers read into c. */
static int request(const char *host, int port, const char *path,
                   const char *auth, const char *accept, uint64_t from,
                   char *err, size_t errlen) {
  int rc;
  http_close(0);
  memset(c.head, 0, sizeof(c.head));
  c.have = c.pos = c.left = 0;
  c.chunked = c.known = c.done = 0;
  if ((c.fd = tcp_connect(host, port, err, errlen)) < 0)
    return -1;
  mbedtls_ssl_init(&c.ssl);
  if ((rc = mbedtls_ssl_setup(&c.ssl, &conf)) ||
      (rc = mbedtls_ssl_set_hostname(&c.ssl, host))) {
    tls_error(err, errlen, "TLS setup", rc);
    return -1;
  }
  mbedtls_ssl_set_bio(&c.ssl, &c.fd, bio_send, bio_recv, NULL);
  while ((rc = mbedtls_ssl_handshake(&c.ssl)))
    if (rc != MBEDTLS_ERR_SSL_WANT_READ && rc != MBEDTLS_ERR_SSL_WANT_WRITE) {
      char what[300];
      snprintf(what, sizeof(what), "TLS with %s", host);
      tls_error(err, errlen, what, rc);
      return -1;
    }

  char req[8192], range[64] = "";
  if (from)
    snprintf(range, sizeof(range), "Range: bytes=%llu-\r\n",
             (unsigned long long)from);
  int n = snprintf(req, sizeof(req),
                   "GET %s HTTP/1.1\r\nHost: %s\r\nUser-Agent: " UA
                   "\r\nConnection: close\r\n%s%s%s%s%s%s%s\r\n",
                   path, host, auth ? "Authorization: " : "", auth ? auth : "",
                   auth ? "\r\n" : "", accept ? "Accept: " : "",
                   accept ? accept : "", accept ? "\r\n" : "", range);
  if (n >= (int)sizeof(req)) {
    snprintf(err, errlen, "URL too long");
    return -1;
  }
  for (int sent = 0; sent < n; sent += rc)
    if ((rc = mbedtls_ssl_write(&c.ssl, (unsigned char *)req + sent,
                                n - sent)) <= 0) {
      tls_error(err, errlen, "sending the request", rc);
      return -1;
    }

  /* Headers; whatever body came with them stays in c.head. */
  char *end = NULL;
  while (!end) {
    if (c.have >= sizeof(c.head) - 1) {
      snprintf(err, errlen, "response headers from %s too long", host);
      return -1;
    }
    rc = mbedtls_ssl_read(&c.ssl, (unsigned char *)c.head + c.have,
                          sizeof(c.head) - 1 - c.have);
    if (rc == MBEDTLS_ERR_SSL_RECEIVED_NEW_SESSION_TICKET ||
        rc == MBEDTLS_ERR_SSL_WANT_READ)
      continue;
    if (rc <= 0) {
      tls_error(err, errlen, "reading the response", rc ? rc : -1);
      return -1;
    }
    c.have += rc;
    c.head[c.have] = 0;
    end = strstr(c.head, "\r\n\r\n");
  }
  c.pos = end + 4 - c.head;
  int status = 0;
  if (sscanf(c.head, "HTTP/%*d.%*d %d", &status) != 1) {
    snprintf(err, errlen, "no HTTP response from %s", host);
    return -1;
  }
  /* Header lookups stop at the end of the headers: this is the \r of
   * the empty line; the body starts after it, at c.pos. */
  c.head[c.pos - 2] = 0;
  const char *te = header("transfer-encoding");
  const char *cl = header("content-length");
  if (te && !strncasecmp(te, "chunked", 7))
    c.chunked = c.known = 1;
  else if (cl)
    c.left = strtoull(cl, NULL, 10), c.known = 1;
  return status;
}

int http_get(const char *url, const char *auth, const char *accept,
             uint64_t from, uint64_t *length, char *err, size_t errlen) {
  static char cur[4096];
  snprintf(cur, sizeof(cur), "%s", url);
  for (int hop = 0; hop < 5; hop++) {
    char host[256], *path;
    int port = 443;
    if (strncmp(cur, "https://", 8)) {
      snprintf(err, errlen, "not an https URL: %.200s", cur);
      return -1;
    }
    snprintf(host, sizeof(host), "%.*s", (int)strcspn(cur + 8, "/"), cur + 8);
    path = cur + 8 + strlen(host);
    char *colon = strchr(host, ':');
    if (colon)
      *colon = 0, port = atoi(colon + 1);
    int status = request(host, port, *path ? path : "/", auth, accept, from,
                         err, errlen);
    if (status < 0) {
      http_close(0);
      return -1;
    }
    if (status >= 300 && status < 400) {
      const char *loc = header("location");
      char next[sizeof(cur)];
      if (!loc) {
        snprintf(err, errlen, "redirect %d without a location", status);
        http_close(0);
        return -1;
      }
      size_t ll = strcspn(loc, "\r\n");
      if (*loc == '/')
        snprintf(next, sizeof(next), "https://%s%.*s", host, (int)ll, loc);
      else
        snprintf(next, sizeof(next), "%.*s", (int)ll, loc);
      http_close(0);
      snprintf(cur, sizeof(cur), "%s", next);
      /* Registry clients drop the token on redirects: the blob storage
       * behind ghcr.io rejects it. */
      auth = NULL;
      continue;
    }
    if (from && status == 206) {
      /* "bytes <from>-<last>/<size>": it must start where asked. */
      const char *cr = header("content-range");
      unsigned long long start;
      if (!cr || sscanf(cr, "bytes %llu-", &start) != 1 || start != from) {
        snprintf(err, errlen, "%s sent another range than bytes=%llu-",
                 host, (unsigned long long)from);
        http_close(0);
        return -1;
      }
    } else if (status != 200 || from) {
      snprintf(err, errlen, "HTTP %d from %.200s%s", status, cur,
               from && status == 200 ? " (no range support)" : "");
      http_close(0);
      return -1;
    }
    *length = c.known && !c.chunked ? c.left : 0;
    return 1;
  }
  snprintf(err, errlen, "too many redirects");
  http_close(0);
  return -1;
}

int http_get_small(const char *url, const char *auth, const char *accept,
                   char *buf, size_t n, char *err, size_t errlen) {
  uint64_t len;
  int req = http_get(url, auth, accept, 0, &len, err, errlen);
  if (req < 0)
    return -1;
  size_t got = 0;
  int r = 0;
  while (got < n - 1 && (r = http_read(req, buf + got, n - 1 - got)) > 0)
    got += r;
  http_close(req);
  buf[got] = 0;
  if (r < 0) {
    char why[200];
    snprintf(err, errlen, "reading %.200s failed: %s", url,
             http_strerror(r, why, sizeof(why)));
    return -1;
  }
  return 0;
}
