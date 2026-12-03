# ps5-bootc payload

Installs and starts ps5-bootc Linux from PS5 OS. Run `ps5-bootc` from
ps5-payload-manager: it opens its page in the PS5 browser, also at
`http://<PS5>:8085/` on the LAN. Running it again opens the page, or takes over from an
older one that has no job running.

- **Start Linux** shows what boots: the USB drive when it has the boot files,
  else `/data/ps5-linux/` (`data_dir=`). It sends ps5-linux-loader, built in,
  to the ELF loader on port 9021, with `data_dir=` put after the loader's
  `PS5BOOTC_DATA_DIR=` marker, after writing the installer's settings into
  `initrd.img` there if it has the installer. The Boot choice is for that
  start only: the default, its rollback (`psboot.entry=2`), or an entry
  from `ps5boot-entries.txt` on the USB drive, which stage-1 writes; the
  loader adds it after `cmdline.txt` from its `PS5BOOTC_CMDLINE=` marker.
- **Install Linux**, the image picked from those on ghcr.io
  (names from `.github/images.json`, published on Pages; tags from the
  registry) or typed in:
  - **USB drive**: writes the image's `ps5root` partition over the drive's,
    straight from ghcr.io, its first MiB last once the sha256 matches. The
    FAT (with `cmdline.txt`) stays. A btrfs or xfs root, which PS5 OS
    cannot make, it empties instead and puts the newest kernel and
    installer from `ps5-boot` on the FAT with `target=usb`: the next start
    of Linux installs the image there.
  - **M.2 SSD**: puts the boot files into `data_dir=`, where our
    loader looks when no USB drive has them. "Install an image" gets the kernel
    and the installer from `ghcr.io/eseiker/ps5-boot`; the next start of
    Linux installs the image to an M.2 SSD that has no Linux yet. "Keep the
    Linux on the M.2 SSD" gets the kernel and stage-1 alone.
- **Advanced**: the installer's dry run and Wi-Fi (else the one PS5 OS
  uses, which the loader hands over in memory), the `ps5-boot` tag (`latest`, `pr-<n>` or a full ref) and updating
  the boot files on the USB drive and in `data_dir=` to it, the folder
  itself, and `cmdline.txt` on the USB drive or in `data_dir=`.

The settings live in `/data/ps5-bootc.conf` (`image=`, `boot=`, `dryrun=1`,
`wifi_ssid=`, `wifi_psk=`, `filesystem=`, `label=`, `data_dir=`).
`data_dir=` defaults to `/data/ps5-linux/` and must be under `/data/`. The installer gets them as
`/ps5-bootc-install.conf` at the front of `initrd.img`. The M.2 SSD's root
gets `label=`, and `cmdline.txt` in `data_dir=` boots it. `ps5boot.<key>` in an
existing `cmdline.txt` is still read as `psboot.<key>`.

It only writes `/dev/daNpM` nodes with an ext4, btrfs or xfs file system
labelled `ps5root` (or one it emptied for the installer), or else the GPT
partition named `ps5root`; it reads whole USB disks only for their GPT,
and never opens the internal SSD or the flash.

## Build

Rust nightly with [ps5-rust](https://github.com/neokuze/ps5-rust)
(`deps.sh` pins it) and the ps5-payload-sdk:

```sh
PS5_BOOTC_LOADER=ps5-linux-loader.elf ./build.sh   # without it, it downloads the loader
```

`cargo test` runs it on the host against a stand-in registry and file
system.
