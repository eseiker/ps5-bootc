# Needs PS5_PAYLOAD_SDK, and what ../reinstall/deps.sh fetches (zstd,
# Mbed TLS, the CA list): the network part is the reinstall payload's.
include $(PS5_PAYLOAD_SDK)/toolchain/prospero.mk

R := ../reinstall
DEPS ?= $(R)/deps
ZSTD_SRC ?= $(DEPS)/zstd
MBEDTLS_SRC ?= $(DEPS)/mbedtls
CA_BUNDLE ?= $(DEPS)/cacert.pem

ZSTD := $(wildcard $(ZSTD_SRC)/lib/common/*.c $(ZSTD_SRC)/lib/decompress/*.c)
MBEDTLS := $(wildcard $(MBEDTLS_SRC)/library/*.c)
CFLAGS := -O2 -Wall -I$(ZSTD_SRC)/lib -DZSTD_DISABLE_ASM -DZSTD_LEGACY_SUPPORT=0 \
	-I$(MBEDTLS_SRC)/include -I$(R) -DMBEDTLS_USER_CONFIG_FILE='"tls-config.h"' \
	-DCA_BUNDLE='"$(abspath $(CA_BUNDLE))"' \
	-ffile-prefix-map=$(MBEDTLS_SRC)=mbedtls -ffile-prefix-map=$(ZSTD_SRC)=zstd
LIBS := -lSceNet -lSceRandom -lSceSystemService -lSceRegMgr

ps5-bootc-data-boot.elf: main.c bootfiles.c $(R)/http.c $(R)/registry.c $(ZSTD) $(MBEDTLS) $(R)/tls-config.h $(CA_BUNDLE)
	$(CC) $(CFLAGS) -o $@ $(filter %.c,$^) $(LIBS)

clean:
	rm -f ps5-bootc-data-boot.elf
