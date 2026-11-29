/* Changes to Mbed TLS's default configuration, read through
 * MBEDTLS_USER_CONFIG_FILE. TLS client only. */

/* No OS entropy source that Mbed TLS knows on PS5 OS: http.c supplies
 * mbedtls_hardware_poll from sceRandomGetRandomNumber (getentropy on
 * the host). */
#define MBEDTLS_NO_PLATFORM_ENTROPY
#define MBEDTLS_ENTROPY_HARDWARE_ALT

/* http.c does its own sockets. */
#undef MBEDTLS_NET_C
#undef MBEDTLS_TIMING_C
#undef MBEDTLS_SSL_SRV_C
#undef MBEDTLS_SSL_COOKIE_C
#undef MBEDTLS_SSL_CACHE_C
#undef MBEDTLS_SSL_TICKET_C
/* No persistent keys. */
#undef MBEDTLS_PSA_CRYPTO_STORAGE_C
#undef MBEDTLS_PSA_ITS_FILE_C
