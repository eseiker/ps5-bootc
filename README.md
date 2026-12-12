# images

OS images for psboot. For now: bootc images for the PlayStation 5, built on Bazzite, Aurora, Bluefin and
Bluefin LTS (and their -dx images), AlmaLinux (bootc and Atomic Desktop), BlueBuild's Fedora base images, Arch
(bootcrew), Debian (DaemonCores) and ALT Atomic, with the
[ps5-linux-patches](https://github.com/ps5-linux/ps5-linux-patches) kernel
(on Bazzite's [OGC kernel](https://github.com/OpenGamingCollective/linux)
for the Bazzite images), and for Apple Silicon Macs ([below](#apple-silicon)). `bootc upgrade` and
`bootc rollback` work as on any bootc system.

## How it boots

The PS5 loader starts a kernel from a FAT partition, with `cmdline.txt` there
if there is one, and knows nothing about bootc or UEFI. So the FAT has an ESP's layout:
`psboot/uboot-shim` is U-Boot, which the loader starts first, and
`EFI/BOOT/BOOTX64.EFI` a UKI of psboot's own kernel and stage-1: `ps5boot`,
which is [psboot](https://github.com/psboot-dev/psboot) with the PS5's part on
top ([psboot-ps5](https://github.com/psboot-dev/psboot-ps5), which builds them). It finds the root, shows a boot menu and kexecs the
BLS entry picked; psboot's README has what it boots and how. The OS gets
`/sys/firmware/efi`, `efibootmgr` and EFI variables, kept in
`psboot/ubootefi.var` next to the entries. A `bzImage` with `initrd.img`, as
upstream's loader has them, is only read when these two are missing.
`/data/ps5-linux/` has the same files, and an installer that waits follows the
UKI in its file.

```
p2 FAT  "boot"     psboot/uboot-shim (U-Boot), EFI/BOOT/BOOTX64.EFI (UKI: psboot's kernel + stage-1), cmdline.txt and vram.txt if any
p1 ext4 "ps5root"  bootc root (btrfs or xfs when the installer made it)
```

Stage-1 boots the default entry at once, without a menu, as systemd-boot does.
The menu comes for `psboot.menu=10` in cmdline.txt (10 s at every start),
for the payload's "The boot menu on the TV" or `sudo systemctl reboot
menu=10` (one start), and when an entry did not start.
It shows every root's entries.
Arrows or d-pad choose; Enter, cross or options boot; `e` or triangle edits
the entry for one start; `c` or square opens psboot's command line; the
last item reboots into the PS5 OS. A mouse or touchpad points and clicks. A
DualSense works by cable, or by Bluetooth when it is paired in the PS5 OS
or in Linux.

On a PS5 Slim the shim (psboot-ps5's `shim/`) lights the TV before U-Boot, in the
TV's preferred mode, and the picture is handed on to stage-1 and the OS
without a modeset. `psboot.ps5.shim_display=0` in `cmdline.txt` turns that
off, `psboot.ps5.shim_mode=1080p60` (or `1080p120`, `1440p60`, `2160p60`)
sets the mode, `psboot.ps5.keep_display=0` lets the OS set its own. Until a
picture is on, the power LED shows the boot's step. In U-Boot: blue
(preboot), white (bootcmd), orange (ESP found), blue+white (blkmap
created), blue+orange (ESP mapped), white+orange (EFI set up), all three
(bootefi), off (no bootefi ran). Then in psboot-stub: blue (started), white
(addons read), blue+white (loading the kernel), orange (loaded),
blue+orange (starting it), white+orange (it did not start). A hang keeps
the last step's colour.

A new deployment gets 3 tries, as with systemd-boot: stage-1 takes one off
at each boot and `ps5boot-bless.service` clears the counter at
`boot-complete.target`; after three boots that never get there the previous
deployment boots first. `psboot.ps5.boot_tries=` on the OS's command line
or `/etc/kernel/tries` changes the number (`0`: off). Executables in
`/etc/ps5boot/health.d` or `/usr/lib/ps5boot/health.d` run before
`boot-complete.target`; one that fails, or is not done after 90 s, keeps
the boot from counting as good. Nothing reboots on its own. An image ships
psboot in `/usr/lib/ps5boot/`, and `psboot-update.service` puts it on the
USB drive's FAT or the M.2 SSD's ESP at every boot when it is newer than the
one there, never older (`psbootctl update`, as systemd-boot-update.service
does). Linux cannot write `/data`: the payload keeps the boot files there at
the newest.

The FAT is mounted at `/boot/efi`. Without `cmdline.txt` the payload starts
Linux with `console=tty0 idle=halt preempt=full`, without
`vram.txt` (hex) with 512 MiB of VRAM. In `cmdline.txt`:

- `psboot.root=` names the root: `LABEL=`, `UUID=`, `PARTLABEL=`,
  `PARTUUID=` or `/dev/...` (default `LABEL=ps5root`, after 10 s
  `LABEL=ps5root-m2`). A root without entries boots the XBOOTLDR or ESP on
  its disk that has them (the composefs backend). A named root that is
  missing after 30 s stops the boot; without one, stage-1 then boots the
  first GPT partition that has BLS entries, USB drives before the SSD.
  A root without BLS entries boots the Linux entries of its grub.cfg,
  else the kernels in `/boot` beside their initrds
  (`auto-linux-<kernel file>`).
- `psboot.entry=` boots the BLS entry with that id (its file name, or the
  deployment's, which stays the same across updates; both are in
  `ps5boot-entries.txt` on the FAT) without a menu. An id that is gone
  boots the default entry.
- `psboot.menu=` is how many seconds the menu waits before the default
  entry boots. Without it there is no menu unless something fails; with
  `0`, never.
- `psboot.ps5.rollback=1` boots the root's previous deployment (the first
  entry that is not the default one and has not failed) without a menu;
  the payload's "previous deployment" sends it, for one start.
- `psboot.ui=text`: the menu as text on the console.
- `psboot.shell` opens a shell in stage-1 (serial console only).
- Any other argument is added to the deployment's, for one start. Lasting
  ones belong in `build/ps5/rootfs/usr/lib/bootc/kargs.d/10-ps5.toml`.
- The kernel's CPU mitigations are on; for games, `mitigations=off` here
  turns them off (or `sudo rpm-ostree kargs --append=mitigations=off`).

Reboots kexec into stage-1, so they stay in Linux. What systemd asks of the
next boot works as on systemd-boot: `sudo systemctl reboot
--boot-loader-entry=ID` (that entry once), `--boot-loader-menu=30` (the menu
once), `--firmware-setup` (back to the PS5 OS). The reboot parameter does the
same: `sudo systemctl reboot entry=ostree-1` (`menu=N`, `root=SPEC`) and
`sudo systemctl reboot ps5`.

psboot-ps5's `psboot` payload starts Linux from a web UI in the PS5 browser
(also at `http://<PS5>:8085/`), which also reinstalls the USB drive, sets up
booting without one and edits `cmdline.txt`; see
[psboot-ps5](https://github.com/psboot-dev/psboot-ps5). Add
`https://ps5.psboot.dev/payloads.json` to
[ps5-payload-manager](https://github.com/itsPLK/ps5-payload-manager) under
Settings → Manage Sources. Its images are the `ps5` entry of this
repository's [catalog](https://images.psboot.dev/catalog.json):
`.github/images.json` with the names' prefix, the installer's runtime and
each disk image's digest (`disks`, by `<name>:<tag>`, which the payload
installs it by) per platform, on Pages (`.github/workflows/catalog.yml`,
again after each run of the boot and images workflows).

## Images

Each `ps5` entry in [`.github/images.json`](.github/images.json) is built as
`ghcr.io/<owner>/ps5-<name>:latest` from its `base`, all of them after
every run of the kernel workflow that succeeds (daily, and on pushes to
main that touch the build), even when the kernel did not change. The
`per_release` entries (BlueBuild) are built for the two newest Fedora
releases as `:<release>`, the newest also as `:latest`; move on with
`bootc switch ghcr.io/<owner>/ps5-<name>:<release>`.

The PS5 layer (`Containerfile`, `build/`) swaps in the PS5 kernel and adds
kernel arguments, warm reboot and the Wi-Fi/Bluetooth helpers. The PS5
packages (`kernel-ps5*` and `ps5-platform` RPMs, `linux-ps5` on Arch and
Debian, `kernel-image-ps5` on ALT) conflict with every other kernel, so the
package manager never pulls the stock one back in. The kernel starts SELinux, as Fedora and EL
expect; Debian images add an `lsm=` kernel argument that starts AppArmor instead, as Debian's kernels do.

Arch and Debian have no desktop (wired network and SSH). Where the base has
no first-boot setup (Arch, Debian, ALT's Onyx), systemd-homed asks for the
first user on the console before the display manager starts.

## Install

### Flash a USB drive

```sh
oras pull ghcr.io/<owner>/ps5-bazzite-disk:latest
zstd -d ps5-bazzite.img.zst
```

Every build pushes `ps5-<name>-disk` with the image's tags. The image
is only as big as its content; the root grows to the USB drive on first boot.
There is no user yet: the desktop's own first-boot setup asks for one, or
Anaconda's `initial-setup` where the desktop has none (all of Bazzite).

### Reinstall from the PS5

In the `psboot` payload, Install Linux → USB drive writes the newest disk
image of the image the USB drive follows, or another one. **It erases the
Linux install on the USB drive.** For a btrfs or xfs root it empties the
drive's root and sets up the installer: the next start of Linux installs
the image (needs the network, as below).

### btrfs, xfs and the composefs backend

Disk images are ext4 on bootc's ostree backend. The installer
(psboot-ps5's `ps5-install`, also what stage-1 runs) makes other roots with
this repository's method (`crates/ps5-bootc-method`, `bootc install
to-filesystem`) in a small runtime it gets into RAM
(`ghcr.io/<owner>/ps5-install-runtime`, from `runtime/`; `runtime=` in the
payload's `/data/psboot.conf` or the image's `/usr/lib/ps5-install/runtime` picks another, e.g. a pull request's
`:pr-<n>`):

- `--filesystem btrfs` (with `compress=zstd:1`) or `xfs`; in the payload,
  the file system under Install Linux.
- `--backend composefs` (`backend=` in `/data/psboot.conf`, the
  payload's Advanced → bootc backend), on any of the file systems: the
  kernels and entries go on the ESP of the root's disk (the USB drive's
  FAT, or the M.2 SSD's below), and ext4 gets fs-verity.
- `--label` (`label=`): the root's label, `ps5root` on the USB drive and
  `ps5root-m2` on the SSD otherwise (up to 16 characters on ext4, 12 on
  xfs); the installer then points `psboot.root=` in `cmdline.txt` at it.

### M.2 SSD

The root can live on the M.2 SSD; stage-1 finds it by
`psboot.root=LABEL=ps5root-m2`. **This erases the SSD for PS5 OS.**

1. Format the SSD in PS5 OS (Settings → Storage → M.2 SSD Storage).
2. Boot Linux from the USB drive: `sudo ps5-install init`. Partition 1
   is the root, partition 2 a 1 GiB ESP at the end for the composefs backend
   (SSDs partitioned before it have none: init again, or convert below).
3. Boot PS5 OS once. It must not ask to format the SSD; if it does, don't.
4. Boot Linux from the USB drive: `sudo ps5-install install [IMAGE]`
   (`--filesystem btrfs` or `xfs` for those, `--label` for another label).
5. Reboot. Take `psboot.root=` out of `cmdline.txt` to boot the USB drive
   again.

Then in the `psboot` payload, Install Linux → M.2 SSD → "Keep the Linux
on the M.2 SSD" puts the boot files from psboot-ps5's `ghcr.io/<owner>/ps5boot` into
`/data/ps5-linux/` (Advanced → "Folder without a USB drive" picks another
under `/data`), where the loader looks when no USB drive has them, and the
USB drive can come out. Linux cannot update those files: the payload does,
when it starts and the registry has newer ones.

An install converts in place with `sudo ps5-install method convert --target
m2|usb [--filesystem FS] [--backend BACKEND] [IMAGE]`: the M.2 SSD's from the
USB drive's Linux, the USB drive's from the SSD's. It checks first whether the
step can be done in place and says why not. ext4 becomes btrfs
(`btrfs-convert`), and btrfs goes back to the ext4 it was while ext4's copy
in `ext2_saved` is kept (losing what was written since); other file systems
don't convert. ostree becomes composefs and composefs ostree: the image (by
default the one it follows) is installed beside the old install, whose
`/var` and changes to `/etc` come along (layered packages and hand-added
kernel arguments don't). composefs on an SSD partitioned before the ESP gives
the root's last GiB for one (ext4 or btrfs only); the USB drive's FAT is its
ESP. The old install waits in `/ps5-ostree` or `/ps5-composefs`:
`--rollback` goes back to it, `--finish` deletes it and `ext2_saved` once the
new one boots.

### With nothing but the PS5

1. Format the SSD in PS5 OS.
2. In the `psboot` payload, under Install Linux → M.2 SSD, pick an
   image and get the installer: U-Boot, the UKI and the installer from
   psboot-ps5's `ghcr.io/<owner>/ps5boot`. The file system (ext4, btrfs or xfs) is
   picked there too. A Wi-Fi and a root label under Advanced are optional;
   otherwise PS5 OS's Wi-Fi and `ps5root-m2` are used.
3. Start Linux with ethernet or that Wi-Fi. After a 30 s
   countdown (turn the PS5 off to keep the SSD) it partitions the SSD,
   installs and boots the image. Progress is on screen and at
   `http://<the PS5's address>:8085/`, like the payload; its Cancel and
   Restart buttons need the `?token=` address the TV shows, and Cancel
   stops before the next step.

It only writes an SSD with no finished install. Start Linux rewrites the
installer's settings, so a new image or turning the dry run off takes
effect without getting the boot files again. Linux cannot read `/data`: to
change `cmdline.txt` there, use the payload.

### Trying stage-1 and the installer

psboot-ps5's `ghcr.io/<owner>/ps5boot` holds the boot files alone: the payload
takes `:latest`, psboot-ps5's main (a pull request's payload build its
`:pr-<n>`). The installer runs this repository's method in
`ghcr.io/<owner>/ps5-install-runtime`, the newest. The payload's Advanced → "Boot files" writes them to
the USB drive and `/data/ps5-linux/`, keeping `cmdline.txt` and the
installer's settings.

## PS5 Pro

The images are the same for every model. The Pro's GPU runs on its own
Viola firmware when it is there, else on Cyan Skillfish. That firmware is
Sony's: our loader passes what it dumps in the initrd, and stage-1 puts it
in front of the deployment's initramfs and keeps a copy in
`/var/lib/ps5boot/firmware/`. Check with `sudo dmesg | grep "PS5 Pro"`.
Untested on real hardware.

## Apple Silicon

The `asahi` entries of [`.github/images.json`](.github/images.json) (Bluefin LTS and its -dx image, AlmaLinux
bootc and Atomic Desktop, BlueBuild's Fedora base images) are built for arm64 as `ghcr.io/<owner>/asahi-<name>`, for Macs that boot
[psboot-asahi](https://github.com/psboot-dev/psboot-asahi): psboot kexecs the image's kernel. That kernel
(`kernel/asahi/`, `kernel-asahi*` and `asahi-platform` RPMs in `ghcr.io/<owner>/asahi-kernel`) is
[Asahi Linux's](https://github.com/AsahiLinux/linux) at the tag and commit in `kernel/asahi/linux.rev`, with the 16K config of
[Fedora Asahi Remix's kernel](https://gitlab.com/fedora-asahi/kernel-asahi). The images add Asahi's userspace
from the base's repositories (EL: EPEL and CentOS Hyperscale's Asahi repository): `dracut-asahi` (the
firmware the Asahi installer put on the ESP), `speakersafetyd`, `asahi-audio`, `tiny-dfr` and `update-m1n1`, set to
make the ESP's `m1n1/boot.bin` of psboot-asahi's m1n1 and U-Boot (in `/usr/lib/psboot-asahi/`, from its commit in
`build/asahi/psboot-asahi.rev`) and the image's device trees. Nothing runs it on an upgrade: after one that changed
the kernel or that commit, run `sudo update-m1n1` and reboot.

These images are unofficial: they are not made, supported or endorsed by Asahi Linux, Fedora Asahi Remix or
Universal Blue. Report problems here, not to them.

## Build locally

On x86_64 Linux with root podman:

```sh
sudo bash kernel/build.sh                 # OGC_TAG=<tag> for Bazzite's
sudo podman build --build-arg BASE_IMAGE=ghcr.io/ublue-os/bazzite:stable \
    --build-arg KERNEL_IMAGE=localhost/ps5-kernel:latest -t ps5-bazzite .
sudo bash disk/make-disk.sh localhost/ps5-bazzite ps5-bazzite.img
sudo bash tests/disk-test.sh                # and the other tests/*.sh
```

On arm64 with rosetta, image builds work with `--build-arg LINT=0`; disks
don't (`bootc install` fails there), so build them in CI (`disk`
workflow).

An Apple Silicon image, on arm64 Linux:

```sh
sudo bash kernel/asahi/build.sh
sudo podman build --build-arg PLATFORM=asahi --build-arg BASE_IMAGE=ghcr.io/ublue-os/bluefin:lts \
    --build-arg KERNEL_IMAGE=localhost/asahi-kernel:latest -t asahi-bluefin-lts .
```

## Not done yet

- Only tested on a PS5 Slim.
- Apple Silicon: untested, no disk image or installer yet.
- AlmaLinux: untested on hardware.
- bootcrew's Debian and Ubuntu (no dpkg database, composefs backend, no
  `--bootloader=none`).
- Checking image signatures: CI signs the images (cosign, keyless), but
  containers-policy.json names a keyless signer by e-mail only and a GitHub
  workflow's certificate has none, so the images carry no policy.

## Credits

This repository only packages other people's work:

- [ps5-linux](https://github.com/ps5-linux) (theflow, c0w, resulknad and
  [contributors](https://github.com/ps5-linux/ps5-linux-loader#credits)):
  the kernel patches, image builder and helpers, IW620 driver, loader and
  logo (the penguin in the boot logo, psboot-ps5's `shim/logo.svg`, with bootc's
  container from [containers/common](https://github.com/containers/common/tree/main/logos)).
- [ps5-payload-sdk](https://github.com/ps5-payload-dev/sdk) by
  john-tornblom, [ps5-rust](https://github.com/neokuze/ps5-rust) by
  neokuze (in psboot-ps5's payload).
- [ps5-payload-manager](https://github.com/itsPLK/ps5-payload-manager) and
  [ps5-payloads-mirror](https://github.com/itsPLK/ps5-payloads-mirror) by
  itsPLK.
- [Asahi Linux](https://asahilinux.org/) and [Fedora Asahi Remix](https://fedora-asahi-remix.org/): the
  Apple Silicon kernel, its config and the Mac userspace.
- [Universal Blue](https://universal-blue.org/), [Fedora](https://fedoraproject.org/),
  CentOS, [AlmaLinux](https://almalinux.org/), [bootcrew](https://github.com/bootcrew/mono),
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
| `ps5-platform` RPM (helpers, psboot, installer: from psboot-ps5) | helpers: none stated upstream; GPL-2.0, GPL-3.0, MIT, Apache-2.0, BSD, OFL-1.1 (Inter) and others; linux-firmware's |
| `ps5-*` bootc images | the base image's, plus the above |
| `asahi-kernel` image, `kernel-asahi*` RPMs | GPL-2.0-only |
| `asahi-*` bootc images | the base image's, plus the above |

The kernel source is this repository plus the
upstream commit in the image label `dev.psboot.images.patches-ref` (and
`dev.psboot.images.ogc-tag`; for `asahi-kernel`, `dev.psboot.images.linux-tag`
and `dev.psboot.images.config-ref`); Alpine packages come from Alpine's aports.

## Disclaimer

This is an unofficial hobby project, not affiliated with, endorsed or
sponsored by Sony Interactive Entertainment. PlayStation and PS5 are
trademarks of Sony Interactive Entertainment Inc.

This project does not endorse or encourage jailbreaking or circumventing
device protections and has no exploit code of its own.
Whether you may run any of this on your console depends on where you live
and the agreements you accepted.

Running it can void your warranty, get your console or account banned,
lose data, or damage hardware. The software is provided "as is", without
warranty of any kind (see sections 7 and 8 of the [license](LICENSE)).
