# Needs PS5_PAYLOAD_SDK.
include $(PS5_PAYLOAD_SDK)/toolchain/prospero.mk

CFLAGS := -O2 -Wall

ps5-bootc-data-boot.elf: main.c
	$(CC) $(CFLAGS) -o $@ $^

clean:
	rm -f ps5-bootc-data-boot.elf
