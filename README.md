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
`ps5boot` is kboot, a kexec boot loader that knows no platform
(`crates/kboot*`), with the PS5's part on top (`crates/ps5boot`).
It reads BLS entries in `/boot/loader/entries` or `loader/entries` (also
ones naming a `uki`) and unified kernel images in `EFI/Linux`, in
systemd-boot's order, so it also boots an ESP that bootc's composefs
backend filled for systemd-boot; a UKI is split into kernel and initrd
for the kexec. An entry without `root=` gets the first root partition
of its architecture on its disk, as systemd's gpt-auto would find it. While it
lists entries it mounts file systems read-only without replaying their
journals. The generic `kboot` binary also boots PCs and arm64 boards
([kboot on PCs and boards](#kboot-on-pcs-and-boards); in QEMU:
`tests/kboot-qemu.sh`). It finds roots on LVM (linear and striped LVs) and in LUKS1
and LUKS2 volumes, all opened read-only: when the root it looks for is not
found and a volume is locked, it asks for the passphrase on the screen (a
keyboard) or the console; the menu has an item to unlock others. The
passphrases go on to the entry's initrd as
`/etc/cryptsetup-keys.d/luks-<UUID>.key`, where systemd-cryptsetup looks
before it asks. Under Secure Boot the kernel is locked down and kexec
loads only kernels signed by a key it trusts: built in, in the firmware's
db, or in shim's MOK list. Started by a distribution's shim (kboot's UKI
as `grubx64.efi` next to it, signed with a key enrolled with `mokutil`),
it boots that distribution's signed kernels, as QEMU shows with Ubuntu's.
kboot says when it refuses one.

Stage-1 shows a boot menu on the TV: every root's entries as icons, the
default one highlighted, booting it after 8 s without input. Any input
stops the countdown; arrows (keyboard or d-pad) choose, Enter, cross or
options boot, `c` on a keyboard opens a shell; the last item reboots into
the PS5 OS. A mouse, a touchpad (the DualSense's too: tap or press) or a
tablet moves a cursor: pointing at an entry highlights it, a click boots
it. An entry's icon is `.VolumeIcon.png`, `.svg` or `.icns` at the top of
its file system, else its os-release `LOGO` from its own
`/usr/share/icons/hicolor` or `/usr/share/pixmaps`, else a letter in its
`ANSI_COLOR`. When /boot is a file system of its own, the icon comes from
the entry's `root=` (with `rootflags=subvol=`; on LVM, or in a LUKS volume
once it is open), mounted read-only. Input: USB keyboards and mice, a DualSense
by cable, or by Bluetooth (press its PS button) when it is paired in the
PS5 OS or in Linux. For it stage-1 loads amdgpu, so starts take a few
seconds longer. There is no menu with `ps5boot.entry=` (also the
payload's pick for one start), nor while the installer runs.

```
p2 FAT  "boot"     bzImage, initrd.img (stage-1), cmdline.txt, vram.txt
p1 ext4 "ps5root"  bootc root (btrfs or xfs when the installer made it)
```

The FAT is mounted at `/boot/efi`; updates never touch it. In
`cmdline.txt`:

- `ps5boot.entry=` picks the BLS entry: a number (`2` is the rollback
  deployment) or an id from `ps5boot-entries.txt`, which stays the same
  across updates (the ostree deployment, `composefs=`, else the file name).
  An id that is gone boots the default entry.
- `ps5boot.root=` names the root: `LABEL=`, `UUID=`, `PARTLABEL=`,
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
`ps5boot.root=` and `ps5boot.entry=` for that start only; `cmdline.txt`
stays. Without a USB drive there is no list, only the default and its
rollback.
- `ps5boot.menu=` sets the menu's countdown in seconds; `0`: no menu.
- `ps5boot.shell` opens a shell in stage-1 (serial console only).
- `ps5boot.ui=text`: the menu as text on the console instead of a picture;
  `ps5boot.ui=kms` draws it through KMS rather than on `/dev/fb0` first.
- `ps5boot.hop=0`: after the menu, kexec the entry directly instead of
  through its deployment's stage-1 (for finding why the console then has
  no picture).

Keep the file: without it the loader falls back to its built-in command
line. Reboots kexec into stage-1, so they stay in Linux; `sudo systemctl
reboot ps5` is a firmware reboot, back to the PS5 OS. `entry=`, `root=`
and `menu=` after `systemctl reboot` count as `ps5boot.` ones for that
start, e.g. `sudo systemctl reboot entry=2` boots the rollback.

The loader (`ps5-linux-loader.elf`) is built daily from upstream main,
with `payload/loader`'s patches (look in `/data/ps5-linux/` or the payload's
`data_dir=`, take the payload's kernel arguments for one start, pass the
Bluetooth pairings and Wi-Fi/GPU firmware on). The `ps5-bootc` payload
has it built in and starts it from a web UI in the PS5 browser (also at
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

BlueBuild variants are built for the two newest current Fedora releases;
move on with `bootc switch ghcr.io/<owner>/ps5-<name>:<release>`.

The PS5 layer (`Containerfile`, `build/`) swaps in the PS5 kernel (dnf
drops akmods built for the stock one) and adds kernel arguments, warm
reboot and the Wi-Fi/Bluetooth helpers. `ps5-platform` conflicts with every
other kernel, so `dnf install` and `rpm-ostree install` never pull the
stock kernel back in.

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
characters on ext4, 12 on xfs); the installer then points `ps5boot.root=`
in `cmdline.txt` at it.

### M.2 SSD

The root can live on the M.2 SSD; stage-1 finds it by
`ps5boot.root=LABEL=ps5root-m2`. **This erases the SSD for PS5 OS.**

1. Format the SSD in PS5 OS (Settings → Storage → M.2 SSD Storage).
2. Boot Linux from the USB drive: `sudo ps5-bootc-install init`. Partition 1
   is the root, partition 2 a 1 GiB ESP at the end for the composefs backend
   (SSDs partitioned before it have none: init again for composefs).
3. Boot PS5 OS once. It must not ask to format the SSD; if it does, don't.
4. Boot Linux from the USB drive: `sudo ps5-bootc-install install [IMAGE]`
   (`--filesystem btrfs` or `xfs` for those, `--label` for another label).
5. Reboot. Take `ps5boot.root=` out of `cmdline.txt` to boot the USB drive
   again.

Then in the `ps5-bootc` payload, Install Linux → M.2 SSD → "Keep the Linux
on the M.2 SSD" puts the kernel and stage-1 from `ghcr.io/eseiker/ps5-boot`
into `/data/ps5-linux/` (Advanced → "Folder without a USB drive" picks another
under `/data`), where our loader looks when no USB drive has them, and
the USB drive can come out.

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
`initrd.img`, `install.img`, `cmdline.txt`, `vram.txt`): `:latest` from
main, `:pr-<n>` from a pull request that changes `stage1/` or `crates/`,
minutes after a push. The payload's Advanced → "Boot files" writes the first three to
the USB drive and `/data/ps5-linux/`, keeping `cmdline.txt` and the
installer's settings.

## PS5 Pro

The images are the same for every model. The Pro's GPU runs on its own
Viola firmware when it is there, else on Cyan Skillfish. That firmware is
Sony's: our loader passes what it dumps in the initrd, and stage-1 puts it
in front of the deployment's initramfs and keeps a copy in
`/var/lib/ps5-bootc/firmware/`. Check with `sudo dmesg | grep "PS5 Pro"`.
Untested on real hardware.

## kboot on PCs and boards

kboot also boots x86_64 and arm64 machines. `ghcr.io/eseiker/kboot:latest`
holds, for each, what `build/kboot.sh` makes from Fedora's kernel (from
fedora-bootc): `kboot-<arch>.efi`, a unified kernel image for UEFI, and
`kboot-<arch>.linux` with `kboot-<arch>.initrd` for anything that starts a
kernel itself (SYSLINUX, U-Boot). The initramfs has kboot and the modules
for disks, USB, input and file systems (on arm64 also SoC USB, PHYs,
clocks and the like), which kboot loads as devices show up. The menu draws
on the firmware's framebuffer; without one (most boards without UEFI) it
is text on the serial console, with the terminal's arrow keys and Enter.
No firmware files, so no Bluetooth adapter that needs them. It lists the
BLS entries on every disk: Fedora, bootc (ostree, or composefs with
systemd-boot's ESP), not Windows or Ubuntu's GRUB menu. Secure Boot has to
be off for now.

```sh
podman artifact pull ghcr.io/eseiker/kboot:latest
mkdir kboot && podman artifact extract ghcr.io/eseiker/kboot:latest kboot   # kboot-{x86_64,aarch64}.{efi,linux,initrd}
```

To try it on a UEFI machine, copy `kboot-x86_64.efi` to
`EFI/BOOT/BOOTX64.EFI` (arm64: `kboot-aarch64.efi` to `BOOTAA64.EFI`) on a
FAT USB drive and start that from the firmware's boot menu. To install it
next to the boot loader there is, on the ESP (`/boot/efi` on Fedora and
bootc; `--part` is its partition number):

```sh
sudo install -D kboot-x86_64.efi /boot/efi/EFI/kboot/kboot.efi
sudo efibootmgr --create --disk /dev/nvme0n1 --part 1 --label kboot \
    --loader '\EFI\kboot\kboot.efi' --unicode 'kboot.menu=5'
```

That puts it first in the boot order; `efibootmgr --bootnum <n>
--delete-bootnum` takes it out. `--unicode` gives kboot's arguments
(`kboot.root=`, `kboot.entry=`, `kboot.menu=`, `kboot.shell`; any other is
added to the entry's), as `ps5boot.*` in `cmdline.txt` on a PS5. Copy a
new `kboot.efi` over the old one to update it.

A board whose U-Boot has no UEFI (`bootefi`) starts the other two, for
example from `extlinux/extlinux.conf` on its boot partition:

```
LABEL kboot
    LINUX /kboot-aarch64.linux
    INITRD /kboot-aarch64.initrd
    FDTDIR /dtbs
    APPEND console=ttyS2,1500000
```

The kernel kboot boots gets the same device tree (kexec passes it on); a
BLS entry's `devicetree` is not used. The board needs Fedora's kernel to
support it.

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
- Debian and other non-RPM bases (composefs backend, no
  `--bootloader=none`).
- Image signing.
- Booting a root with a kernel in `/boot` but no BLS entries.

## Credits

ps5-bootc only packages other people's work:

- [ps5-linux](https://github.com/ps5-linux) (theflow, c0w, resulknad and
  [contributors](https://github.com/ps5-linux/ps5-linux-loader#credits)):
  the kernel patches, image builder and helpers, IW620 driver, loader and
  logo.
- [ps5-payload-sdk](https://github.com/ps5-payload-dev/sdk) by
  john-tornblom, [ps5-rust](https://github.com/neokuze/ps5-rust) by
  neokuze, and the Rust crates in `payload/Cargo.lock`.
- [ps5-payload-manager](https://github.com/itsPLK/ps5-payload-manager) and
  [ps5-payloads-mirror](https://github.com/itsPLK/ps5-payloads-mirror) by
  itsPLK.
- [Universal Blue](https://universal-blue.org/), [Fedora](https://fedoraproject.org/),
  CentOS, [bootc](https://github.com/bootc-dev/bootc),
  [Open Gaming Collective](https://github.com/OpenGamingCollective),
  [Alpine Linux](https://alpinelinux.org/).
- [Inter](https://rsms.me/inter/) by Rasmus Andersson, the boot menu's
  font (`crates/kboot-ui/fonts`, OFL-1.1).

## License

This repository's code is [Apache-2.0](LICENSE). What it builds carries
the licenses of what is in it:

| Artifact | Licenses |
|---|---|
| `ps5-kernel*` images, `kernel-ps5*` RPMs | GPL-2.0-only |
| `ps5-platform` RPM (helpers, stage-1, installer) | helpers: none stated upstream; GPL-2.0, GPL-3.0, MIT, Apache-2.0, BSD, OFL-1.1 (Inter) and others; linux-firmware's |
| `ps5-*` bootc images | the base image's, plus the above |
| `ps5-linux-loader.elf` | GPL-3.0 |
| `kboot-*` | GPL-2.0-only (Fedora's kernel), GPL-2.0 (BusyBox), LGPL-2.1+ (systemd-stub), kboot's Apache-2.0 and its crates' |
| `ps5-bootc.elf` payload | GPL-3.0 (SDK, ps5-rust, the loader in it), and its crates' MIT, Apache-2.0, ISC and others |

The sources of the loader, the payload (with its crates) and the SDK are
published next to the ELFs on Pages. The kernel source is this repository plus the
upstream commit in the image label `dev.ps5-bootc.patches-ref` (and
`dev.ps5-bootc.ogc-tag`); Alpine packages come from Alpine's aports;
`kboot-*`'s kernel and BusyBox from Fedora's and Ubuntu's source packages.

## Disclaimer

This is an unofficial hobby project, not affiliated with, endorsed or
sponsored by Sony Interactive Entertainment. PlayStation and PS5 are
trademarks of Sony Interactive Entertainment Inc.

ps5-bootc does not endorse or encourage jailbreaking or circumventing
device protections and has no exploit code of its own. The loader on
Pages is upstream ps5-linux-loader with two patches that only add a place
to look for the boot files and pass pairings and firmware on to Linux.
Whether you may run any of this on your console depends on where you live
and the agreements you accepted.

Running it can void your warranty, get your console or account banned,
lose data, or damage hardware. The software is provided "as is", without
warranty of any kind (see sections 7 and 8 of the [license](LICENSE)).
