# ps5-bootc payload

A PS5 payload that installs and starts ps5-bootc Linux. Run it from ps5-payload-manager: it opens its page in
the PS5 browser, also at `http://<PS5>:8085/` on the LAN, where it needs the code in the address the page in
the PS5 browser shows (`?token=`). It reinstalls the USB drive from
`ghcr.io/<owner>/ps5-<name>`, puts the boot files for the M.2 SSD into `/data/ps5-linux/`, edits `cmdline.txt`,
and starts Linux with the built-in ps5-linux-loader. The payload finds the boot files (`psboot/uboot-shim` and
`EFI/BOOT/BOOTX64.EFI`, else `bzImage` with `initrd.img`; on a USB drive, else in `data_dir`, or as
`psboot.ps5.from=usb|data_dir` says), reads them with `cmdline.txt` and `vram.txt` (both optional) and sends them after
the loader on the ELF loader's connection, the loader's stdin (`loader/handoff.patch`). The Wi-Fi networks reach Linux only
in memory, as `/psboot/connection.json`, with the Bluetooth pairings.

Settings live in `/data/ps5-bootc.conf`: `image=`, `boot=`, `dryrun=1`, `wifi_ssid=`, `wifi_psk=`,
`filesystem=`, `backend=`, `label=`, `data_dir=` (under `/data/`).

Build (Rust nightly, [ps5-rust](https://github.com/neokuze/ps5-rust) pinned by `deps.sh`, ps5-payload-sdk):
`PS5_BOOTC_LOADER=ps5-linux-loader.elf ./build.sh`; without it the payload downloads the loader from Pages and runs it
only if its sha256 is `PS5_BOOTC_LOADER_SHA256` at build time.

Test on a Linux host: `./deps.sh && cargo test` (needs `cpio`, `zstd`, `mke2fs`, `sfdisk`, `mkfs.vfat`, `mcopy`).
