# ps5-bootc payload

Installs and starts ps5-bootc Linux from PS5 OS. Run `ps5-bootc` from
ps5-payload-manager: it opens its page in the PS5 browser, also at
`http://<PS5>:8085/` on the LAN. Running it again opens the page, or takes over from an
older one that has no job running.

- **Start Linux**: sends ps5-linux-loader, built in, to the ELF loader on
  port 9021, after rewriting the installer's settings in
  `/data/ps5-linux/initrd.img` from `ps5-install.txt` if it has them.
- **Erase and reinstall** the USB stick: writes the image's `ps5root`
  partition over the stick's, straight from ghcr.io, its first MiB last
  once the sha256 matches. The FAT (with `cmdline.txt`) and the partition
  table stay. The image field starts with what the stick follows (the
  newest ostree `.origin`), or after a failed run, with
  `ps5-reinstall.last` on the FAT.
- **Without a stick**: puts the boot files into `/data/ps5-linux/`, where
  our loader looks when no stick has them. With a stick in it copies them
  (its `cmdline.txt` must have `ps5boot.root=`). Without one it gets the
  kernel and the installer from `ghcr.io/eseiker/ps5-boot` (`boot=` in
  `ps5-install.txt` picks a tag) and adds the installer's settings,
  including the Wi-Fi PS5 OS uses; the next start of Linux installs the
  `image=` to an M.2 SSD that has no Linux yet.
- **Boot files**: writes `bzImage`, `initrd.img` and `install.img` of a
  `ps5-boot` tag (`latest`, `pr-<n>` or a full ref) to the stick and
  `/data/ps5-linux/`, to try stage-1 or the installer without new disk
  images.
- **cmdline.txt** on the stick or in `/data/ps5-linux/`.

It only opens `/dev/daNpM` nodes with the ext4 label `ps5root`, never
whole disks, the internal SSD or the flash.

## Build

Rust nightly with [ps5-rust](https://github.com/neokuze/ps5-rust)
(`deps.sh` pins it) and the ps5-payload-sdk:

```sh
PS5_BOOTC_LOADER=ps5-linux-loader.elf ./build.sh   # without it, it downloads the loader
```

`tests/ps5-bootc-test.sh` runs it on a host against a stand-in registry
and file system.
