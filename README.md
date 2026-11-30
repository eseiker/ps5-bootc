# ps5-bootc

bootc images for the PlayStation 5: any Fedora or EL bootc image
(Bazzite, Aurora, Bluefin, Bluefin LTS and their -dx images, BlueBuild's
Fedora base images) with the PS5 kernel. Updates and rollback work as on any bootc system
(`bootc upgrade`, `bootc rollback`).

The kernel is [ps5-linux-patches](https://github.com/ps5-linux/ps5-linux-patches),
compiled with the kernel builder of
[ps5-linux-image](https://github.com/ps5-linux/ps5-linux-image).
The Bazzite variants get the same patches on the
[OGC kernel](https://github.com/OpenGamingCollective/linux) that Bazzite
stable ships (`uname -r` like `7.3.5-ogc3.ps5`); the other variants get
them on plain Linux.

## How it boots

The PS5 loader starts `bzImage` + `initrd.img` + `cmdline.txt` from a FAT
partition. It knows nothing about bootc. So the FAT partition holds a
fixed stage-1 (the PS5 kernel and a 1 MB busybox initramfs). Stage-1
mounts the root, picks the default BLS entry that bootc wrote, and
kexecs into that deployment's kernel and initramfs.

```
p2 FAT  "boot"     bzImage, initrd.img (stage-1), cmdline.txt, vram.txt
p1 ext4 "ps5root"  bootc/ostree root, BLS entries in /boot/loader/entries
```

The loader itself (`ps5-linux-loader.elf`) is built daily from upstream
main by the `loader` workflow, with the patches in `payload/loader` (it
also looks in `/data/ps5-linux/`, passes the Bluetooth pairings and the
first PS5's Wi-Fi firmware on from there, and passes the PS5 Pro GPU
firmware on, see [PS5 Pro](#ps5-pro)),
and served on GitHub Pages, together with this repository's payloads, as a
[ps5-payload-manager](https://github.com/itsPLK/ps5-payload-manager)
custom repository. Add `https://eseiker.github.io/ps5-bootc/payloads.json`
under Settings → Manage Sources, or fetch
`https://eseiker.github.io/ps5-bootc/ps5-linux-loader.elf` and send it
with socat.

Updates never touch the FAT partition. It is mounted at `/boot/efi`, and
another computer can edit it too. To boot the rollback deployment once,
add `ps5boot.entry=2` to `cmdline.txt`. `cmdline.txt` is upstream's line
with `root=LABEL=ps5root`. Stage-1 finds the root by `ps5boot.root=`
(default `LABEL=ps5root`) and adds every other argument to those of the
deployment, unless the deployment already has it, so one-off kernel
arguments go at its end, for example
`... preempt=full systemd.unit=multi-user.target`. Arguments that belong
to the deployment (`root=`, `ostree=`, `rw`, `init=`, ...) are dropped.
Keep the file: without it the loader falls back to its built-in command
line, and a warm reboot becomes a firmware reboot. Arguments meant to stay belong in `build/kargs.toml`, which
updates and rollbacks carry; `cmdline.txt` never changes with them.
`ps5boot.shell` opens a shell in stage-1 (serial console only: stage-1
has no USB keyboard driver). See `stage1/init`.

## Layout

| Path | What |
|---|---|
| `kernel/` | Kernel build: upstream config + `bootc.config`, packaged as RPMs (`kernel-ps5.spec`) in `ghcr.io/<owner>/ps5-kernel` |
| `kernel/ogc/` | The PS5 patches merged into Bazzite's OGC kernel, for `ghcr.io/<owner>/ps5-kernel-ogc` |
| `stage1/` | Stage-1 initramfs (busybox + kexec), and the installer layer for an install without a stick (`stage1/installer`), shipped inside the kernel image |
| `Containerfile`, `build/` | The PS5 layer, the same for every variant |
| `disk/` | Writes the USB image |
| `build/m2/` | `ps5-m2-install`: puts the root on the M.2 SSD |
| `payload/reinstall/` | PS5 payload that reinstalls a disk image onto the stick from PS5 OS |
| `payload/data-boot/` | PS5 payload that puts the boot files into `/data/ps5-linux/`, to start (or install) without a stick |
| `payload/loader/` | The patches the loader on Pages is built with |
| `tests/` | Stage-1 test with a stub kexec; kernel RPM and pin test with dnf |

A variant is one line in `.github/workflows/images.yml`: a name and a base
image. Each is pushed as `ghcr.io/<owner>/ps5-<name>`.

| Variants | Base | Tags |
|---|---|---|
| `bazzite`, `bazzite-gnome`, `bazzite-deck`, `bazzite-deck-gnome`, `bazzite-dx`, `bazzite-dx-gnome` | `ghcr.io/ublue-os/<name>:stable` | `:latest` |
| `aurora`, `aurora-dx`, `bluefin`, `bluefin-dx` | `ghcr.io/ublue-os/<name>:stable` | `:latest` |
| `bluefin-lts`, `bluefin-dx-lts` | `ghcr.io/ublue-os/bluefin(-dx):lts` (EL) | `:latest` |
| `fedora-base`, `fedora-silverblue`, `fedora-kinoite`, `fedora-cosmic` | The [BlueBuild base images](https://github.com/blue-build/base-images) of the same name | `:<release>`, `:latest` |

The BlueBuild-based variants follow Fedora's support policy: they are
built from the two newest current releases (Bodhi), as `:<release>`, with
`:latest` on the newer one. When a new Fedora release comes out, the
oldest one stops getting builds; move to a newer one with
`bootc switch ghcr.io/<owner>/ps5-<name>:<release>`.

What the PS5 layer changes on top of the base image:

1. Replaces the stock kernel with the PS5 kernel packages, in one dnf
   transaction. dnf also removes the akmods `kmod-*` packages that depend
   on the stock kernel; they cannot load into another kernel version
   anyway. Packages that only need some kernel stay.
2. Stores the Oberon GPU firmware (`cyan_skillfish*`) uncompressed. The
   PS5 amdgpu patches write into the firmware buffer, and firmware
   decompressed from `.xz` is read-only.
3. Adds kernel arguments (`build/kargs.toml`), a mount for the FAT
   partition at `/boot/efi`, and the PS5 wifi and Bluetooth helpers.
   The Bluetooth chips stay out of USB autosuspend
   (`btusb.enable_autosuspend=0` and `build/bluetooth`): a suspended chip
   can take the Salina xHCI down with it.
   Reboots go through kexec into stage-1 (`build/warm-reboot`, after
   ps5-linux-tools' `ps5-linux-warm-reboot.sh`): a firmware reboot from
   Linux leaves a PS5 at "no signal". So `bootc upgrade` and a reboot,
   or Bazzite's first-boot hardware setup, work as on a PC. Installs
   `kexec-tools` if the base image lacks it.
4. Rebuilds the initramfs, with amdgpu in it on every variant.

### Kernel packages

The kernel image holds four RPMs built from `kernel/kernel-ps5.spec`:

| Package | Holds |
|---|---|
| `kernel-ps5` | Metapackage for the two below |
| `kernel-ps5-core` | `vmlinuz`, `config`, `System.map`; provides `kernel`, `kernel-core`, `kernel-uname-r` |
| `kernel-ps5-modules` | All modules, including the IW620 wifi driver; provides `kernel-modules`, `kernel-modules-core` |
| `ps5-platform` | PS5 helpers, units, stage-1; conflicts with every other kernel, protected from removal |

The split follows other Fedora custom kernels, and the pin follows Fedora
Asahi Remix's `asahi-platform-metapackage`. So `rpm-ostree install` or a
derived Containerfile's `dnf install` works for packages that need a
kernel, and refuses anything built for the stock kernel (an akmods
`kmod-*`, `kernel-devel-matched`) instead of adding a second kernel.

## Download a disk image

Every image build also pushes the USB image for a first install, as an OCI
artifact with the same tags as the container image:
`ghcr.io/<owner>/ps5-<variant>-disk:latest`, and `:<release>` for the
BlueBuild-based variants. Images are compressed with zstd.

An image is only as big as its content, with 2 GiB to spare, so write it
to any stick it fits on. On first boot, `ps5-grow-root.service` grows the
root partition and its filesystem to the end of the stick, the way
ps5-linux-image's `grow-rootfs` does; it leaves M.2 drives alone.

The image has no user account: the base images expect their installer to
make one. On first boot the desktop's own setup asks for one where it
exists and runs when there is no user (GNOME's `gnome-initial-setup`,
KDE's `plasma-setup`). Every other variant, all of Bazzite's included
(Bazzite ships neither), gets Anaconda's `initial-setup` before the
login screen: its GUI where the image has a display manager, falling
back to text mode on the console if the GUI fails, and text mode
elsewhere.

```sh
oras pull ghcr.io/eseiker/ps5-bazzite-disk:latest          # or:
podman artifact pull ghcr.io/eseiker/ps5-bazzite-disk:latest &&
    podman artifact extract ghcr.io/eseiker/ps5-bazzite-disk:latest .
zstd -d ps5-bazzite.img.zst
```

The `disk` workflow still writes one by hand, as a run artifact.

### Reinstall from the PS5

Once a stick has been flashed, a new disk image can go onto it from PS5
OS: run `ps5-bootc-reinstall` from ps5-payload-manager (or send
`ps5-bootc-reinstall.elf` to the ELF loader). It downloads the disk
image of the image the stick's install follows (or the one named in
`ps5-reinstall.txt` on the FAT partition) and writes its root partition
onto the stick's. **This erases the Linux install on the
stick.** See [payload/reinstall](payload/reinstall/README.md).

### Install to the M.2 SSD

The root can live on the PS5's M.2 SSD instead of the stick. The stick
stays: the PS5 loader only reads the FAT partition of a USB stick, so
stage-1 keeps starting from there and finds the root on the SSD by
`ps5boot.root=LABEL=ps5root-m2` in `cmdline.txt`. The stick's own root
is left as it is, as a fallback: take that argument out of `cmdline.txt`
(on any computer) and the PS5 boots from the stick again. **This erases
the SSD, and PS5 OS cannot use it for games any more.**

1. Fit the SSD and format it in PS5 OS (Settings → Storage → M.2 SSD
   Storage).
2. Boot Linux from the stick and run `sudo ps5-m2-install init`. It writes
   the partition table where the PS5 kernel looks for it on an M.2 drive
   (the layout of ps5-linux-tools' `m2_init`: PS5 OS keeps the first
   32 MiB and the last 34224 sectors of the drive, which are left alone).
3. Boot PS5 OS once. It must not ask to format the SSD. If it does, do
   not format: that would erase the SSD again.
4. Boot Linux from the stick and run `sudo ps5-m2-install install`. It
   writes the root partition of the disk image of the image this install
   follows (or the one named, e.g.
   `sudo ps5-m2-install install ghcr.io/eseiker/ps5-aurora:latest`) onto
   the SSD while it downloads, gives it its own UUID and the label
   `ps5root-m2`, grows it to the whole partition, and points the BLS
   entries and `cmdline.txt` at it. It also puts the running kernel and
   stage-1 onto the FAT partition: stage-1 needs a kernel with NVMe built
   in, and the FAT files never change otherwise.
5. Reboot. The first boot from the SSD asks for a user, like a freshly
   flashed stick. `bootc upgrade` and `bootc rollback` work as on the
   stick.

PS5 OS may ask to format the SSD later, for example after a crash while
starting a payload. Do not: it erases the Linux install on it.

### Start without the stick

Once Linux has booted from the SSD with the stick in, run
`ps5-bootc-data-boot` in PS5 OS (ps5-payload-manager, ps5-bootc
repository). It copies the boot files from the stick to
`/data/ps5-linux/`, where the loader from this repository's Pages looks
when no stick has them. Then the stick can come out. Linux cannot reach
`/data`, so `cmdline.txt` is edited there from PS5 OS. Bluetooth
pairings from PS5 OS still come over: the loader puts them into the
initrd, and stage-1 hands them to the root. So does the IW620 Wi-Fi
firmware of the first PS5, which the loader dumps beside the boot files
and Linux otherwise copies from the stick. See
[payload/data-boot](payload/data-boot/README.md).

### Install with nothing but the PS5

Without any stick, the `ps5-bootc-data-boot` payload and stage-1 do the
whole install, over ethernet or the Wi-Fi PS5 OS uses (the PS5 Slim's
MediaTek MT7961, the PS5 Pro's MT7925 or the first PS5's NXP IW620).
**This erases
the SSD, and PS5 OS cannot use it for games any more.**

1. Fit the SSD and format it in PS5 OS (Settings → Storage → M.2 SSD
   Storage).
2. Write the image to install into `/data/ps5-linux/ps5-install.txt` from
   PS5 OS, for example over FTP:

   ```
   image=ghcr.io/eseiker/ps5-bazzite:latest
   ```

3. Run `ps5-bootc-data-boot`. With no stick in, it reads the kernel, the
   installer initramfs (`install.img`: stage-1 plus `stage1/installer`)
   and `cmdline.txt` out of the start of that image's disk image on
   ghcr.io, a few dozen MiB of it, and writes them to `/data/ps5-linux/`,
   with the settings from `ps5-install.txt` in front of the initramfs.
   It adds the SSID and passphrase of the Wi-Fi PS5 OS has set up, from
   its registry, unless `ps5-install.txt` has `wifi_ssid=` (and
   `wifi_psk=`) lines of its own. They stay in `/data/ps5-linux/initrd.img`.
4. Plug in the ethernet cable, or stay in reach of that Wi-Fi, and start
   ps5-linux-loader. Stage-1 does
   not find `LABEL=ps5root-m2` and runs the installer: after a 30 second
   countdown on screen (turn the PS5 off to keep the SSD), it runs
   `ps5-m2-install init`, joins the Wi-Fi, gets an address by DHCP and runs
   `ps5-m2-install install` with the image, then boots it. What it does
   shows on screen, and once it has an address, on a web page at
   `http://<the PS5's address>/` (the address is on screen too), which
   stays up if the install fails. Writing the image takes a while; the
   log says every minute how much is written.
5. Boot PS5 OS once and check that it does not ask to format the SSD. If
   it does, do not format.

The installer only writes an SSD with no Linux on it yet: one without
the `ps5root-m2` partition, or with an install that did not finish
(start the loader again to retry). Once Linux is on it, stage-1 finds
the root and boots it, so the installer stays in the initramfs without
doing anything. Running the payload again later brings the kernel and
stage-1 on `/data` up to date. See
[stage1/installer/run](stage1/installer/run) and
[payload/data-boot](payload/data-boot/README.md).

## PS5 Pro

The images are the same for every model. The kernel patches drive the
PS5 Pro's GPU (`1002:13da`, `1002:13dc`) with the Cyan Skillfish firmware
of linux-firmware, like the other models, or with its own Viola firmware
(`amdgpu/viola_*.bin`, 64 compute units) when all of it loads. That
firmware is Sony's, so it is not in the images: ps5-linux-loader dumps it
beside the boot files on every start (`lib/firmware/amdgpu/` on the
stick, or in `/data/ps5-linux/`). amdgpu loads it from the initramfs, and
on bootc that is the deployment's, which stage-1 starts with kexec, not
the FAT's `initrd.img`. So, instead of upstream's
`ps5-stage-gpu-firmware`:

1. The loader from this repository's Pages puts the dumped firmware into
   the initrd it starts (`payload/loader/initrd-files.patch`), from the
   stick and from `/data`.
2. On a PS5 Pro, stage-1 puts it in front of the deployment's initramfs,
   as an uncompressed cpio archive, and keeps a copy in
   `/var/lib/ps5-bootc/firmware/amdgpu/` for starts that do not bring it
   (a warm reboot, or the upstream loader after one start with ours).

Without it amdgpu falls back to the Cyan Skillfish firmware. Check with
`sudo dmesg | grep "PS5 Pro"`. `amdgpu.dpm=0` (from upstream's images)
leaves the Viola SMU backend (GPU clock and temperature) off.

The Pro's Bluetooth (MediaTek `0e8d:3605`) stays out of USB autosuspend
like the other chips, and the stick-less installer carries the MT7925
Wi-Fi driver.

## Build locally

On an x86_64 Linux host with root podman:

```sh
sudo bash kernel/build.sh                 # or STAGING=<kernel-builder staging dir>
                                          # OGC_TAG=v7.3.5-ogc3 for the Bazzite kernel
sudo podman build --build-arg BASE_IMAGE=ghcr.io/ublue-os/bazzite:stable \
    --build-arg KERNEL_IMAGE=localhost/ps5-kernel:latest -t ps5-bazzite .
sudo bash disk/make-disk.sh localhost/ps5-bazzite ps5-bazzite.img   # [size-MB]
sudo bash tests/stage1-test.sh
sudo bash tests/kernel-pin-test.sh
sudo bash tests/disk-test.sh
sudo bash tests/m2-test.sh
bash tests/data-boot-test.sh
```

On an arm64 host with rosetta (for example OrbStack), image builds work
with `--build-arg LINT=0`. Disks cannot be built there:
`bootc container lint` and `bootc install` fail under rosetta with
`Function not implemented (os error 38)`, and under qemu-user with
`setns: Invalid argument` (bootc enters the host mount namespace). Build
disks in CI (`disk` workflow) or on x86_64.

## Not done yet

- Only tested on a PS5 Slim: not on a PS5 Pro or the first PS5.
- Debian (bootcrew/mono) and other non-RPM bases. They use the composefs
  backend, where `bootc install --bootloader=none` is not supported.
- Image signing.

## Credits

ps5-bootc only packages other people's work for bootc. Linux on the PS5
is theirs:

- [ps5-linux](https://github.com/ps5-linux): the kernel patches
  ([ps5-linux-patches](https://github.com/ps5-linux/ps5-linux-patches)),
  the image builder and PS5 helpers
  ([ps5-linux-image](https://github.com/ps5-linux/ps5-linux-image)), the
  IW620 wifi patches
  ([ps5-linux-mwifiex](https://github.com/ps5-linux/ps5-linux-mwifiex)),
  the loader
  ([ps5-linux-loader](https://github.com/ps5-linux/ps5-linux-loader)) and
  the logo used as the loader icon. By theflow, c0w, resulknad and the
  contributors listed in the
  [loader credits](https://github.com/ps5-linux/ps5-linux-loader#credits).
- [ps5-payload-sdk](https://github.com/ps5-payload-dev/sdk) by
  john-tornblom, which the loader and the payloads are built
  with. [zstd](https://github.com/facebook/zstd), which the reinstall and
  data-boot payloads decompress the disk images with, and
  [Mbed TLS](https://github.com/Mbed-TLS/mbedtls) and the Mozilla CA list
  as [certifi](https://github.com/certifi/python-certifi) packages it,
  which it downloads them with.
- [ps5-payload-manager](https://github.com/itsPLK/ps5-payload-manager) and
  [ps5-payloads-mirror](https://github.com/itsPLK/ps5-payloads-mirror) by
  itsPLK: the custom repository format, and the mirror the loader icon is
  fetched from.
- [Universal Blue](https://universal-blue.org/) (Bazzite, Aurora, Bluefin)
  and [Fedora](https://fedoraproject.org/) / CentOS bootc for the base
  images, and [bootc](https://github.com/bootc-dev/bootc).
- [Open Gaming Collective](https://github.com/OpenGamingCollective): the
  OGC kernel under the Bazzite variants.
- [Alpine Linux](https://alpinelinux.org/): busybox and kexec-tools for
  stage-1, and the packages the installer carries.

## License

The code in this repository (scripts, Containerfiles, the RPM spec and the
stage-1 init) is under the [Apache License 2.0](LICENSE).

What it builds is not. Each artifact carries the licenses of what is in it:

| Artifact | Contains | Licenses |
|---|---|---|
| `ps5-kernel`, `ps5-kernel-ogc` images, `kernel-ps5*` RPMs | Linux (OGC for `-ogc`) with ps5-linux-patches, NXP mwifiex | GPL-2.0-only |
| `ps5-platform` RPM | PS5 helpers from ps5-linux-image; stage-1 with busybox, kexec-tools, musl; the installer initramfs with those plus bash, curl, OpenSSL, zstd, e2fsprogs, util-linux, wpa_supplicant, the kernel's GPU and network modules and their firmware (linux-firmware) | helpers: no license stated upstream; GPL-2.0-only, GPL-3.0, MIT, Apache-2.0, BSD and others; firmware: redistributable, as in linux-firmware |
| `ps5-*` bootc images | The base image plus the above | Those of the base image and its packages |
| `ps5-linux-loader.elf` on Pages | ps5-linux-loader with the patches in `payload/loader`, built with ps5-payload-sdk | GPL-3.0 |
| `ps5-bootc-data-boot.elf` on Pages | `payload/data-boot` built with ps5-payload-sdk, zstd and Mbed TLS, with the Mozilla CA list | GPL-3.0 (SDK), Apache-2.0 (this repository, Mbed TLS), BSD-3-Clause (zstd), MPL-2.0 (CA list) |
| `ps5-bootc-reinstall.elf` on Pages | `payload/reinstall` built with ps5-payload-sdk, zstd and Mbed TLS, with the Mozilla CA list | GPL-3.0 (SDK), Apache-2.0 (this repository, Mbed TLS), BSD-3-Clause (zstd), MPL-2.0 (CA list) |

Sources: the loader (with its patches), this repository's payloads, and
the SDK, zstd and Mbed TLS they link (and the CA list) are published as
tarballs next to the ELFs on Pages, with the license text (see `build-info.json`). The
kernel is built from this repository and the upstream commit in the image
label `dev.ps5-bootc.patches-ref` (and `dev.ps5-bootc.ogc-tag`). busybox and kexec-tools are Alpine
packages, as is what the installer carries; their source is in Alpine's
aports.

## Disclaimer

This is an unofficial hobby project. It is not affiliated with, endorsed
by or sponsored by Sony Interactive Entertainment. PlayStation and PS5 are
trademarks of Sony Interactive Entertainment Inc.

ps5-bootc does not endorse or encourage jailbreaking or circumventing the
protections of any device. This repository has no exploit code of its
own. The loader on Pages is upstream ps5-linux-loader, built so that users
of these images do not have to build it, with two patches that only add
a place to look for the Linux boot files and pass the Bluetooth
pairings and the Wi-Fi and PS5 Pro GPU firmware on to Linux. Whether you may run
any of this on your console depends on where you live and on the
agreements you accepted. That is your responsibility.

Running it can void your warranty, get your console or account banned,
lose data, or damage hardware. The software is provided "as is", without
warranty of any kind (see sections 7 and 8 of the [license](LICENSE)).
