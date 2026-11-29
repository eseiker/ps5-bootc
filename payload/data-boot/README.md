# ps5-bootc-data-boot

A PS5 payload that copies the Linux boot files from the USB stick to
`/data/ps5-linux/` on the console's own storage, so that a ps5-bootc
install on the M.2 SSD starts without the stick.

The loader on this repository's Pages (`ps5-linux-loader`, with
`payload/loader/data-path.patch`) looks for `bzImage`, `initrd.img`,
`cmdline.txt` and the rest in `/data/ps5-linux/` when no stick has them.
A stick that has them still wins, so plugging one in boots from it.

## Use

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
- Bluetooth pairings made in PS5 OS after that no longer reach Linux
  (`ps5-bt-sync.json` lands in `/data/ps5-linux/`). Pair in Linux.
- Stage-1 on `/data` does not change with updates; it does not need to.
  After a new stick image, run the payload again to copy its files.

## Build

```sh
make PS5_PAYLOAD_SDK=/opt/ps5-payload-sdk
```
