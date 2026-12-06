# ps5-bootc

bootc images for the PlayStation 5: Bazzite, Aurora, Bluefin, Bluefin LTS
(and their -dx images) and BlueBuild's Fedora base images, with the
[ps5-linux-patches](https://github.com/ps5-linux/ps5-linux-patches)
kernel (on Bazzite's [OGC kernel](https://github.com/OpenGamingCollective/linux)
for the Bazzite variants). `bootc upgrade` and `bootc rollback` work as on
any bootc system.

## How it boots

The PS5 loader starts `bzImage`, `initrd.img` and `cmdline.txt` from a FAT
partition and knows nothing about bootc. So the FAT holds a fixed stage-1
(the PS5 kernel and a small initramfs: busybox and `ps5boot` in
Rust), which finds the root, picks a BLS entry and kexecs into it.
`ps5boot` is [psboot](https://github.com/eseiker/psboot), a kexec boot
loader that knows no platform, with the PS5's part on top
(`crates/ps5boot`). It reads BLS entries and unified kernel images (also
an ESP bootc's composefs backend filled for systemd-boot), finds roots on
LVM and in LUKS volumes, and under Secure Boot boots kernels signed by a
key the kernel trusts; its README has the details.

The PS5 has no UEFI, so the FAT's `bzImage` is U-Boot behind a bzImage
header (psboot's uefi plugin) and `initrd.img` a UKI of the kernel and
stage-1 on psboot-stub, the same kind of EFI application psboot is on a PC.
U-Boot starts it (anything the loader appends goes after stage-1 in its
initrd), and stage-1 kexecs the OS with UEFI still there:
`/sys/firmware/efi`, `efibootmgr` and EFI variables, which persist in
`psboot/ubootefi.var` on the file system the entries are on (`/boot/psboot`
on the root, or at the top of an ESP mounted as /boot).

On a PS5 Slim the shim (`stage1/shim`, the PS5's part of psboot's U-Boot
shim) lights the TV itself before U-Boot: it replays what spcie and amdgpu
did in psboot's stage (`display-replay.txt`), draws the logo, and hands the
screen to U-Boot, which leaves it as it is, then to psboot's kernel
(`spcie.keep_display=1 amdgpu.seamless=1` added to its command line) and,
through a BGRT, to the OS. `psboot.ps5.shim_display=0` turns it off. Until a
picture is on, the power LED shows the step the boot is at (through the
Salina's ICC). In U-Boot: blue (preboot), white
(bootcmd), orange (ESP found), blue+white (blkmap created), blue+orange (ESP
mapped), white+orange (EFI set up), all three (bootefi), off (no bootefi
ran). Then in psboot-stub: blue (started), white (addons read), blue+white
(loading the kernel), orange (loaded), blue+orange (starting it),
white+orange (it did not start). A hang leaves the colour of the last step.

Stage-1 shows a boot menu on the TV: every root's entries as icons, the
default one highlighted, booting it after 8 s without input. Any input
stops the countdown; arrows (keyboard or d-pad) choose, Enter, cross or
options boot, `e` or triangle edits the entry for one start, `c` or square
opens psboot's command line; the last item reboots into the PS5 OS. A mouse, a touchpad (the DualSense's too: tap or press) or a
tablet moves a cursor: pointing at an entry highlights it, a click boots
it. An entry's icon is `.VolumeIcon.png`, `.svg` or `.icns` at the top of
its file system, else its os-release `LOGO` from its own
`/usr/share/icons/hicolor` or `/usr/share/pixmaps`, else a letter in its
`ANSI_COLOR`. When /boot is a file system of its own, the icon comes from
the entry's `root=` (with `rootflags=subvol=`; on LVM, or in a LUKS volume
once it is open), mounted read-only. Input: USB keyboards and mice, a DualSense
by cable, or by Bluetooth (press its PS button) when it is paired in the
PS5 OS or in Linux. For it stage-1 loads amdgpu, so starts take a few
seconds longer. There is no menu with `psboot.entry=` (also the
payload's pick for one start), nor while the installer runs.

```
p2 FAT  "boot"     bzImage (U-Boot), initrd.img (UKI: kernel + stage-1), cmdline.txt, vram.txt
p1 ext4 "ps5root"  bootc root (btrfs or xfs when the installer made it)
```

The FAT is mounted at `/boot/efi`; updates never touch it. In
`cmdline.txt`:

- `psboot.entry=` picks the BLS entry: a number (`2` is the rollback
  deployment) or an id from `ps5boot-entries.txt`, which stays the same
  across updates (the ostree deployment, `composefs=`, else the file name).
  An id that is gone boots the default entry.
- `psboot.root=` names the root: `LABEL=`, `UUID=`, `PARTLABEL=`,
  `PARTUUID=` or `/dev/...` (default `LABEL=ps5root`, after 10 s
  `LABEL=ps5root-m2`). `LABEL=` and `PARTLABEL=` stand in for each other
  when that finds a root that boots. A root without entries boots the
  XBOOTLDR or ESP on its disk that has them (the composefs backend). With no root by that name stage-1
  boots the first GPT partition that has BLS entries, by type: XBOOTLDR
  (`/boot` on its own), ESP, root (x86-64), Linux data; USB drives before
  the SSD. New partitions (disk images, `ps5-bootc-install init`) are root
  (x86-64).
- Any other argument is added to the deployment's, for one-off arguments.
  Lasting ones belong in `build/rootfs/usr/lib/bootc/kargs.d/10-ps5.toml`.

At each start stage-1 writes every root's entries (on the USB drive and
the M.2 SSD) to `ps5boot-entries.txt` next to the boot files on the FAT.
The payload's Start Linux offers them, and its pick goes to the loader as
`psboot.root=` and `psboot.entry=` for that start only; `cmdline.txt`
stays. Without a USB drive there is no list, only the default and its
rollback.
- `psboot.menu=` sets the menu's countdown in seconds; `0`: no menu.
- `psboot.shell` opens a shell in stage-1 (serial console only).
- `psboot.ui=text`: the menu as text on the console instead of a picture;
  `psboot.ui=kms` draws it through KMS rather than on `/dev/fb0` first.
- `psboot.ps5.keep_display=1`, `spcie.keep_display=1` and `amdgpu.seamless=1`,
  in the OS's kernel arguments (`10-ps5.toml`): psboot's amdgpu does not shut
  down for the kexec, so the menu's picture stays on and the OS kernel's log goes
  on in it; the OS's spcie keeps its HDMI bridge as it is and its amdgpu takes
  the running display over without a modeset, both only when a picture is on.
  psboot's own command line wins (`psboot.ps5.keep_display=0` turns it off).
  The kernel side is `kernel/patches/ps5-keep-display-*.patch`.

`ps5boot.<key>`, as these were spelled before, is still read in an existing
`cmdline.txt`. Keep the file: without it the loader falls back to its built-in command
line. Reboots kexec into stage-1, so they stay in Linux; `sudo systemctl
reboot ps5` is a firmware reboot, back to the PS5 OS. `entry=`, `root=`
and `menu=` after `systemctl reboot` count as `psboot.` ones for that
start, e.g. `sudo systemctl reboot entry=2` boots the rollback.

The loader (`ps5-linux-loader.elf`) is built daily from upstream main,
with `payload/loader`'s patches (look in `/data/ps5-linux/` or the payload's
`data_dir=`, take the payload's kernel arguments for one start and put the
payload's cpio archive in front of the initrd). The `ps5-bootc` payload has
it built in, links upstream's offsets and firmware dumps, and makes that
archive: the Bluetooth pairings, PS5 OS's Wi-Fi networks and Wi-Fi/GPU
firmware, the pairings and networks only in memory, as psboot's
`/psboot/connection.json`. It starts the loader from a web UI in the PS5 browser (also at
`http://<PS5>:8085/`), which also reinstalls the USB drive, sets up booting
without one and edits `cmdline.txt`; see
[payload](payload/README.md). Both are on Pages, the
payload as a [ps5-payload-manager](https://github.com/itsPLK/ps5-payload-manager)
repository: add `https://eseiker.github.io/ps5-bootc/payloads.json` under
Settings → Manage Sources.

## Variants

Each is `ghcr.io/<owner>/ps5-<name>`, one line in
`.github/images.json`.

| Variants | Base | Tags |
|---|---|---|
| `bazzite`, `bazzite-gnome`, `bazzite-deck`, `bazzite-deck-gnome`, `bazzite-dx`, `bazzite-dx-gnome` | `ghcr.io/ublue-os/<name>:stable` | `:latest` |
| `aurora`, `aurora-dx`, `bluefin`, `bluefin-dx` | `ghcr.io/ublue-os/<name>:stable` | `:latest` |
| `bluefin-lts`, `bluefin-dx-lts` | `ghcr.io/ublue-os/bluefin(-dx):lts` (EL) | `:latest` |
| `fedora-base`, `fedora-silverblue`, `fedora-kinoite`, `fedora-cosmic` | [BlueBuild base images](https://github.com/blue-build/base-images) | `:<release>`, `:latest` |
| `arch` | bootcrew's `ghcr.io/bootcrew/arch-bootc:latest` | `:latest` |
| `debian` | DaemonCores' `ghcr.io/daemoncores/debian-bootc:latest` (Debian 13) | `:latest` |
| `alt-onyx` | [ALT Atomic](https://alt-atomic.org/)'s `altlinux.space/alt-atomic/onyx/stable:latest` (GNOME) | `:latest` |

BlueBuild variants are built for the two newest current Fedora releases;
move on with `bootc switch ghcr.io/<owner>/ps5-<name>:<release>`.

The PS5 layer (`Containerfile`, `build/`) swaps in the PS5 kernel (dnf
drops akmods built for the stock one) and adds kernel arguments, warm
reboot and the Wi-Fi/Bluetooth helpers. `ps5-platform` conflicts with every
other kernel, so `dnf install` and `rpm-ostree install` never pull the
stock kernel back in.

`arch` and `debian` get the same files as one `linux-ps5` package (pacman,
.deb) that conflicts with their stock kernels. Neither has a desktop:
wired network and SSH, and first boot asks for a user on the console
(systemd-homed's firstboot prompt).
`alt-onyx` gets them as `kernel-image-ps5`, an rpm that conflicts with
ALT's kernels and is essential to apm. Onyx has GNOME but no
gnome-initial-setup, so systemd-homed asks for the first user on the
console too, before GDM starts.

## Install

### Flash a USB drive

```sh
oras pull ghcr.io/eseiker/ps5-bazzite-disk:latest
zstd -d ps5-bazzite.img.zst
```

Every build pushes `ps5-<variant>-disk` with the image's tags. The image
is only as big as its content; the root grows to the USB drive on first boot.
There is no user yet: the desktop's own first-boot setup asks for one, or
Anaconda's `initial-setup` where the desktop has none (all of Bazzite).

### Reinstall from the PS5

In the `ps5-bootc` payload, Install Linux → USB drive writes the newest disk
image of the image the USB drive follows, or another one, onto the USB drive.
**It erases the Linux install on the USB drive.** For a btrfs or xfs root
it only empties the drive's root and sets up the installer: the next start
of Linux installs the image (needs the network, as below).

### btrfs and xfs

Disk images are ext4. The installer (`ps5-bootc-install`, also what stage-1
runs) can make the root btrfs or xfs instead, as `bootc install` does:
it gets a small runtime (`ghcr.io/<owner>/ps5-install-runtime`: Fedora,
bootc, mkfs) into RAM and runs `bootc install to-filesystem` there, which
pulls the image itself straight onto the disk. btrfs gets
`compress=zstd:1`. `runtime=` in the payload's `/data/ps5-bootc.conf` (or `PS5_BOOTC_INSTALL_RUNTIME`)
picks another runtime, e.g. a pull request's `:pr-<n>`.

### composefs backend

Installs use bootc's ostree backend. The payload's Advanced → bootc backend
(or `--backend composefs`, `backend=` in `/data/ps5-bootc.conf`) picks the
composefs backend instead, on any of the file systems: the installer runs
`bootc install to-filesystem --composefs-backend --bootloader=systemd`, which
puts the kernels and entries on the ESP of the root's disk (the USB drive's
FAT, or the M.2 SSD's below); ext4 gets fs-verity. Stage-1 boots the ESP next
to a root that has no entries of its own. Images carry systemd-boot and
bootc's dracut module for it. libblkid cannot read the M.2 SSD's GPT, so
`ps5-bootc-install udev` gives udev (a rule in the images) and the
installer's lsblk the partition types bootc finds the ESP by.

The root's label is `ps5root` on the USB drive and `ps5root-m2` on the SSD
unless `--label` or `label=` in `/data/ps5-bootc.conf` names another (up to 16
characters on ext4, 12 on xfs); the installer then points `psboot.root=`
in `cmdline.txt` at it.

### M.2 SSD

The root can live on the M.2 SSD; stage-1 finds it by
`psboot.root=LABEL=ps5root-m2`. **This erases the SSD for PS5 OS.**

1. Format the SSD in PS5 OS (Settings → Storage → M.2 SSD Storage).
2. Boot Linux from the USB drive: `sudo ps5-bootc-install init`. Partition 1
   is the root, partition 2 a 1 GiB ESP at the end for the composefs backend
   (SSDs partitioned before it have none: init again, or migrate below).
3. Boot PS5 OS once. It must not ask to format the SSD; if it does, don't.
4. Boot Linux from the USB drive: `sudo ps5-bootc-install install [IMAGE]`
   (`--filesystem btrfs` or `xfs` for those, `--label` for another label).
5. Reboot. Take `psboot.root=` out of `cmdline.txt` to boot the USB drive
   again.

Then in the `ps5-bootc` payload, Install Linux → M.2 SSD → "Keep the Linux
on the M.2 SSD" puts the kernel and stage-1 from `ghcr.io/eseiker/ps5-boot`
into `/data/ps5-linux/` (Advanced → "Folder without a USB drive" picks another
under `/data`), where our loader looks when no USB drive has them, and
the USB drive can come out.

An SSD install of ext4 on ostree becomes btrfs on composefs in place with
`sudo ps5-bootc-install migrate`, run from the USB drive: it shrinks the root
by 1 GiB for the ESP, runs `btrfs-convert` and installs the same image beside
the old install, whose `/var` and changes to `/etc` come along (layered
packages and hand-added kernel arguments don't). The old install waits in
`/ps5-ostree`, ext4's copy in `ext2_saved`: `migrate --rollback` goes back,
`migrate --finish` deletes them once the new one boots.

### With nothing but the PS5

1. Format the SSD in PS5 OS.
2. In the `ps5-bootc` payload, under Install Linux → M.2 SSD, pick an
   image and get the installer: the kernel and the installer from
   `ghcr.io/eseiker/ps5-boot`. The file system (ext4, btrfs or xfs) is
   picked there too. A Wi-Fi and a root label under Advanced are optional;
   otherwise PS5 OS's Wi-Fi and `ps5root-m2` are used.
3. Start Linux with ethernet or that Wi-Fi. After a 30 s
   countdown (turn the PS5 off to keep the SSD) it partitions the SSD,
   installs and boots the image. Progress is on screen and at
   `http://<the PS5's address>:8085/`, like the payload.

It only writes an SSD with no finished install. Start Linux rewrites the
installer's settings, so a new image or turning the dry run off takes
effect without getting the boot files again. Linux cannot read `/data`: to
change `cmdline.txt` there, use the payload.

### Trying stage-1 and the installer

`ghcr.io/eseiker/ps5-boot` holds the boot files alone (`bzImage`,
`initrd.img`, `install.img`, `uboot-shim`, `psboot.efi`, `cmdline.txt`,
`vram.txt`; the payload boots `uboot-shim` and `psboot.efi`, the installer
the kernel itself): `:latest` from main, `:pr-<n>` from a pull request that
changes `stage1/` or `crates/`, minutes after a push. The payload's Advanced →
"Boot files" writes them to the USB drive and `/data/ps5-linux/`, keeping `cmdline.txt` and the
installer's settings.

## PS5 Pro

The images are the same for every model. The Pro's GPU runs on its own
Viola firmware when it is there, else on Cyan Skillfish. That firmware is
Sony's: our loader passes what it dumps in the initrd, and stage-1 puts it
in front of the deployment's initramfs and keeps a copy in
`/var/lib/ps5-bootc/firmware/`. Check with `sudo dmesg | grep "PS5 Pro"`.
Untested on real hardware.

## Build locally

On x86_64 Linux with root podman:

```sh
sudo bash kernel/build.sh                 # OGC_TAG=v7.3.5-ogc3 for Bazzite's
sudo podman build --build-arg BASE_IMAGE=ghcr.io/ublue-os/bazzite:stable \
    --build-arg KERNEL_IMAGE=localhost/ps5-kernel:latest -t ps5-bazzite .
sudo bash disk/make-disk.sh localhost/ps5-bazzite ps5-bazzite.img
sudo bash stage1/build.sh work/initrd.img
sudo bash tests/stage1-test.sh work/initrd.img   # and the other tests/*.sh
```

On arm64 with rosetta, image builds work with `--build-arg LINT=0`; disks
don't (`bootc install` fails there), so build them in CI (`disk`
workflow).

## Not done yet

- Only tested on a PS5 Slim.
- bootcrew's Debian and Ubuntu (no dpkg database, composefs backend, no
  `--bootloader=none`).
- Image signing.
- Booting a root with a kernel in `/boot` but no BLS entries.

## Credits

ps5-bootc only packages other people's work:

- [ps5-linux](https://github.com/ps5-linux) (theflow, c0w, resulknad and
  [contributors](https://github.com/ps5-linux/ps5-linux-loader#credits)):
  the kernel patches, image builder and helpers, IW620 driver, loader and
  logo (the penguin in the boot logo, `stage1/shim/logo.svg`, with bootc's
  container from [containers/common](https://github.com/containers/common/tree/main/logos)).
- [ps5-payload-sdk](https://github.com/ps5-payload-dev/sdk) by
  john-tornblom, [ps5-rust](https://github.com/neokuze/ps5-rust) by
  neokuze, and the Rust crates in `payload/Cargo.lock`.
- [ps5-payload-manager](https://github.com/itsPLK/ps5-payload-manager) and
  [ps5-payloads-mirror](https://github.com/itsPLK/ps5-payloads-mirror) by
  itsPLK.
- [Universal Blue](https://universal-blue.org/), [Fedora](https://fedoraproject.org/),
  CentOS, [bootcrew](https://github.com/bootcrew/mono),
  [DaemonCores](https://github.com/DaemonCores), [ALT Atomic](https://alt-atomic.org/),
  [bootc](https://github.com/bootc-dev/bootc),
  [Open Gaming Collective](https://github.com/OpenGamingCollective),
  [Alpine Linux](https://alpinelinux.org/).
- [Inter](https://rsms.me/inter/) by Rasmus Andersson, the boot menu's
  font (in psboot, OFL-1.1).

## License

This repository's code is [Apache-2.0](LICENSE). What it builds carries
the licenses of what is in it:

| Artifact | Licenses |
|---|---|
| `ps5-kernel*` images, `kernel-ps5*` RPMs | GPL-2.0-only |
| `ps5-platform` RPM (helpers, stage-1, installer) | helpers: none stated upstream; GPL-2.0, GPL-3.0, MIT, Apache-2.0, BSD, OFL-1.1 (Inter) and others; linux-firmware's |
| `ps5-*` bootc images | the base image's, plus the above |
| `ps5-linux-loader.elf` | GPL-3.0 |
| `ps5-bootc.elf` payload | GPL-3.0 (SDK, ps5-rust, the loader in it), and its crates' MIT, Apache-2.0, ISC and others |

The sources of the loader, the payload (with its crates) and the SDK are
published next to the ELFs on Pages. The kernel source is this repository plus the
upstream commit in the image label `dev.ps5-bootc.patches-ref` (and
`dev.ps5-bootc.ogc-tag`); Alpine packages come from Alpine's aports.

## Disclaimer

This is an unofficial hobby project, not affiliated with, endorsed or
sponsored by Sony Interactive Entertainment. PlayStation and PS5 are
trademarks of Sony Interactive Entertainment Inc.

ps5-bootc does not endorse or encourage jailbreaking or circumventing
device protections and has no exploit code of its own. The loader on
Pages is upstream ps5-linux-loader with two patches that only add a place
to look for the boot files and take arguments and files for Linux from the
payload.
Whether you may run any of this on your console depends on where you live
and the agreements you accepted.

Running it can void your warranty, get your console or account banned,
lose data, or damage hardware. The software is provided "as is", without
warranty of any kind (see sections 7 and 8 of the [license](LICENSE)).
