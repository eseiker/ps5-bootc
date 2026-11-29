# ps5-bootc-reinstall

A PS5 payload that installs the newest ps5-bootc disk image onto the
Linux USB stick from PS5 OS, so a fresh install needs no other computer.
For updates of a working install, `bootc upgrade` on Linux is enough;
this is for a clean reinstall, such as testing first boot.

**It erases the Linux install on the stick**: users, home directories,
everything on the ext4 root. The next boot starts like a freshly flashed
stick (first-user setup, root grown to the end of the stick).

## Use

1. Run `ps5-bootc-reinstall` from ps5-payload-manager (the ps5-bootc
   repository, see the main README), or send it to the ELF loader:
   `socat -t 99999999 - TCP:<ps5>:9021 < ps5-bootc-reinstall.elf`.
   It shows its progress as PS5 notifications.
2. When it says done, start ps5-linux-loader as usual.

## What it does

- Finds the stick's root: the one `/dev/daNpM` whose ext4 label is
  `ps5root`. It stops if there is none or more than one. It never opens
  whole disks, the internal SSD (`/dev/ssd0*`) or the flash
  (`/dev/sflash0*`).
- Installs the image that the install on the stick follows, the one
  `bootc status` shows (after a `bootc switch`, the new one). It reads
  that from the newest ostree `.origin` file on the ext4, without
  writing. To install another image, put its name into
  `ps5-reinstall.txt` next to `bzImage` on the FAT partition (where
  ps5-linux-loader looks), for example
  `ghcr.io/eseiker/ps5-aurora:latest`; on Linux that is
  `/boot/efi/ps5-reinstall.txt`.
- Downloads `ghcr.io/<owner>/ps5-<variant>-disk:<tag>`, the zstd disk
  image of the `images` workflow, and decompresses it while it
  downloads. HTTPS is its own (Mbed TLS, checked against the Mozilla CA
  list built in): PS5 OS's TLS rejects every public certificate in a
  payload (`0x8095f00c`, unknown CA). From the image's GPT it takes the `ps5root` partition and
  writes only that one, from its start. The FAT partition, and with it
  `cmdline.txt`, stays as it is. The partition table is not touched.
- Keeps the root's first MiB (the ext4 superblock) back until the whole
  download is in and its sha256 matches the registry's digest. Until
  then the old superblock stays, so after a failed run (network gone,
  PS5 turned off) the stick does not boot, but the payload finds the
  partition again and can simply be run again. Such a stick no longer
  says which image it had, so before it writes, the payload saves the
  image's name as `ps5-reinstall.last` next to `bzImage`, and a run
  after a failed one installs that one (`ps5-reinstall.txt` still
  wins).

The writer is tested on a host with `tests/reinstall-test.sh`, the
HTTPS client against ghcr.io with `tests/reinstall-net-test.sh`.

## Build

```sh
./deps.sh   # zstd, Mbed TLS and the CA list, into deps/
make PS5_PAYLOAD_SDK=/opt/ps5-payload-sdk
```

The `loader` workflow builds it with the latest ps5-payload-sdk and
publishes it next to ps5-linux-loader on GitHub Pages. The ELF links
ps5-payload-sdk (GPL-3.0), zstd (BSD) and Mbed TLS (Apache-2.0) and
embeds the Mozilla CA list from certifi (MPL-2.0); their sources are
published next to it.
