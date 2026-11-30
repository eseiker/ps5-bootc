# ps5-bootc-data-boot

A PS5 payload that puts the Linux boot files into `/data/ps5-linux/` on
the console's own storage, so that a ps5-bootc install on the M.2 SSD
starts without a USB stick. With a stick in, it copies them from the
stick. Without one, it takes them from the disk image of the image named
in `/data/ps5-linux/ps5-install.txt`, with the installer, which then
installs that image to the SSD.

The loader on this repository's Pages (`ps5-linux-loader`, with
the patches in `payload/loader`) looks for `bzImage`, `initrd.img`,
`cmdline.txt` and the rest in `/data/ps5-linux/` when no stick has them.
A stick that has them still wins, so plugging one in boots from it.

## Use, from a stick

1. Install to the M.2 SSD (`sudo ps5-m2-install install`, see the main
   README) and boot from the SSD once with the stick in. That first boot
   copies the wifi firmware that the loader dumps onto the stick into
   `/etc/firmware` on the SSD; without a stick Linux cannot read what the
   loader dumps.
2. In PS5 OS, with the stick in, run `ps5-bootc-data-boot` from
   ps5-payload-manager or send `ps5-bootc-data-boot.elf` to the ELF
   loader.
3. Take the stick out and start ps5-linux-loader.

It copies `bzImage`, `initrd.img` (stage-1), `cmdline.txt` and, if there,
`vram.txt` and `path-override.txt`. It refuses when `cmdline.txt` has no
`ps5boot.root=`: stage-1 would then look for the root on the stick.

## Use, without a stick

See "Install with nothing but the PS5" in the main README. In short:
format the SSD in PS5 OS, put `image=ghcr.io/eseiker/ps5-<variant>:latest`
into `/data/ps5-linux/ps5-install.txt` (over FTP), run the payload, plug
in ethernet (or use the Wi-Fi PS5 OS is set up for) and start the loader.

What the payload does then:

- Finds the image's disk image on ghcr.io, as the reinstall payload does
  (`../reinstall/registry.c`, with its HTTPS client), and downloads only
  the start of it: the zstd stream is decompressed as it comes in
  (`bootfiles.c`), the GPT gives the FAT partition `ps5boot`, which comes
  first on the disk, and the download stops once its root directory and
  `bzImage`, `initrd.img`, `install.img`, `cmdline.txt` and `vram.txt`
  are in. That is a few dozen MiB of several GiB.
- Writes `bzImage`, and as `initrd.img` a small cpio archive with
  `ps5-install.conf` (the lines of `ps5-install.txt`; the SSID and
  passphrase of the Wi-Fi connection PS5 OS has set up, read with
  `sceRegMgrGetStr` with the key IDs that ps5-payload-dev/regdump lists,
  unless `ps5-install.txt` sets `wifi_ssid=`; and the time, as the PS5
  has no clock driver for Linux before the network is up) followed by
  `install.img`: stage-1 with the installer (`stage1/installer`).
- Writes `cmdline.txt` from the image's, with
  `ps5boot.root=LABEL=ps5root-m2`. One already in `/data/ps5-linux/` is
  kept, as it may have the user's own arguments, and only gets that
  argument if it names no root. `vram.txt` is written if there is none.

Run again, it brings `bzImage` and the initramfs up to date. Stage-1
runs the installer only when it does not find the SSD's root, and the
installer only writes an SSD with no Linux on it yet (see
`stage1/installer/run`), so the installer can stay in. To drop it,
delete `ps5-install.txt` and run the payload with the stick in.

## Without the stick

Linux cannot read or write `/data`, so:

- To change `cmdline.txt` (one-off kernel arguments, `ps5boot.entry=`),
  edit `/data/ps5-linux/cmdline.txt` from PS5 OS, for example over FTP,
  or put the stick back, edit it there and run the payload again.
  Arguments that should stay belong in the image's kernel arguments
  anyway, and `bootc rollback` needs no `cmdline.txt` change.
- Warm reboots load the running kernel and the deployment's own stage-1
  instead of the FAT files, with `ps5boot.root=` of the running root
  only.
- Bluetooth pairings from PS5 OS still reach Linux, another way: the
  loader writes `ps5-bt-sync.json` to `/data/ps5-linux/`, which Linux
  cannot read, so it also puts the file into the initrd it starts
  (`initrd-files.patch`, an uncompressed cpio in front of stage-1).
  Stage-1 copies it to `/var/lib/ps5-bootc/` on the root, and
  `ps5-bt-sync-stage1.service` imports it there with ps5-bt-sync and
  deletes it, before Bluetooth starts.
- The first PS5's IW620 Wi-Fi firmware, which the loader dumps beside
  the boot files, travels the same way. Stage-1 keeps it in
  `/var/lib/ps5-bootc/firmware/`, where `ps5-stage-firmware.service`
  takes it from when there is none on a stick, and the installer loads
  it from the initrd.
- Stage-1 on `/data` does not change with updates; it does not need to.
  After a new stick image, run the payload again to copy its files, or
  without a stick, to take them from the image again.

The extraction is tested on a host with `tests/data-boot-test.sh`, and
against ghcr.io in `tests/reinstall-net-test.sh`.

## Build

```sh
../reinstall/deps.sh ../reinstall/deps   # zstd, Mbed TLS and the CA list
make PS5_PAYLOAD_SDK=/opt/ps5-payload-sdk
```
