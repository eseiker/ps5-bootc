# ps5-bootc

bootc images for the PlayStation 5: Bazzite, Aurora, Bluefin, Bluefin LTS
(and their -dx images) and BlueBuild's Fedora base images, with the
[ps5-linux-patches](https://github.com/ps5-linux/ps5-linux-patches)
kernel. `bootc upgrade` and `bootc rollback` work as on any bootc system.
The Bazzite variants get the patches on Bazzite's
[OGC kernel](https://github.com/OpenGamingCollective/linux)
(`uname -r` like `7.3.5-ogc3.ps5`).

## How it boots

The PS5 loader starts `bzImage`, `initrd.img` and `cmdline.txt` from a FAT
partition and knows nothing about bootc. So the FAT holds a fixed stage-1
(the PS5 kernel and a small initramfs: busybox and `stage1/ps5boot` in
Rust), which finds the root, picks the default BLS entry and kexecs into
it.

```
p2 FAT  "boot"     bzImage, initrd.img (stage-1), cmdline.txt, vram.txt
p1 ext4 "ps5root"  bootc root
```

The FAT is mounted at `/boot/efi`; updates never touch it. In
`cmdline.txt`:

- `ps5boot.entry=2` boots the rollback deployment once.
- `ps5boot.root=` names the root: `LABEL=`, `UUID=`, `PARTLABEL=` or
  `/dev/...` (default `LABEL=ps5root`, after 10 s `LABEL=ps5root-m2`).
- Any other argument is added to the deployment's, for one-off arguments.
  Lasting ones belong in `build/kargs.toml`.
- `ps5boot.shell` opens a shell in stage-1 (serial console only).

Keep the file: without it the loader falls back to its built-in command
line. Reboots kexec into stage-1, since a firmware reboot leaves a PS5 at
"no signal".

The loader (`ps5-linux-loader.elf`) is built daily from upstream main,
with `payload/loader`'s patches (look in `/data/ps5-linux/`, pass the
Bluetooth pairings and Wi-Fi/GPU firmware on). The `ps5-bootc` payload
has it built in and starts it from a web UI in the PS5 browser (also at
`http://<PS5>:8085/`), which also reinstalls the stick, sets up booting
without one and edits `cmdline.txt`; see
[payload/ps5-bootc](payload/ps5-bootc/README.md). Both are on Pages, the
payload as a [ps5-payload-manager](https://github.com/itsPLK/ps5-payload-manager)
repository: add `https://eseiker.github.io/ps5-bootc/payloads.json` under
Settings → Manage Sources.

## Variants

Each is `ghcr.io/<owner>/ps5-<name>`, one line in
`.github/workflows/images.yml`.

| Variants | Base | Tags |
|---|---|---|
| `bazzite`, `bazzite-gnome`, `bazzite-deck`, `bazzite-deck-gnome`, `bazzite-dx`, `bazzite-dx-gnome` | `ghcr.io/ublue-os/<name>:stable` | `:latest` |
| `aurora`, `aurora-dx`, `bluefin`, `bluefin-dx` | `ghcr.io/ublue-os/<name>:stable` | `:latest` |
| `bluefin-lts`, `bluefin-dx-lts` | `ghcr.io/ublue-os/bluefin(-dx):lts` (EL) | `:latest` |
| `fedora-base`, `fedora-silverblue`, `fedora-kinoite`, `fedora-cosmic` | [BlueBuild base images](https://github.com/blue-build/base-images) | `:<release>`, `:latest` |

BlueBuild variants are built for the two newest current Fedora releases;
move on with `bootc switch ghcr.io/<owner>/ps5-<name>:<release>`.

The PS5 layer (`Containerfile`, `build/`) swaps in the PS5 kernel packages
(dnf drops akmods `kmod-*` built for the stock kernel), stores the GPU
firmware uncompressed (the patches write into it), adds kernel arguments,
the `/boot/efi` mount, warm reboot and the Wi-Fi/Bluetooth helpers, and
rebuilds the initramfs. `ps5-platform` conflicts with every other kernel,
like Fedora Asahi's platform package, so `dnf install` and `rpm-ostree
install` never pull the stock kernel back in.

## Install

### Flash a stick

```sh
oras pull ghcr.io/eseiker/ps5-bazzite-disk:latest
zstd -d ps5-bazzite.img.zst
```

Every build pushes `ps5-<variant>-disk` with the image's tags. The image
is only as big as its content; the root grows to the stick on first boot.
There is no user yet: the desktop's own first-boot setup asks for one, or
Anaconda's `initial-setup` where the desktop has none (all of Bazzite).

### Reinstall from the PS5

In the `ps5-bootc` payload, "Erase and reinstall" writes the newest disk
image of the image the stick follows, or another one, onto the stick.
**It erases the Linux install on the stick.**

### M.2 SSD

The root can live on the M.2 SSD; stage-1 finds it by
`ps5boot.root=LABEL=ps5root-m2`. **This erases the SSD for PS5 OS.**

1. Format the SSD in PS5 OS (Settings → Storage → M.2 SSD Storage).
2. Boot Linux from the stick: `sudo ps5-m2-install init`.
3. Boot PS5 OS once. It must not ask to format the SSD; if it does, don't.
4. Boot Linux from the stick: `sudo ps5-m2-install install [IMAGE]`.
5. Reboot. Take `ps5boot.root=` out of `cmdline.txt` to boot the stick
   again.

Then the `ps5-bootc` payload's "Without a stick" copies the boot files to
`/data/ps5-linux/`, where our loader looks when no stick has them, and the
stick can come out.

### With nothing but the PS5

1. Format the SSD in PS5 OS.
2. In the `ps5-bootc` payload, under "Without a stick", set `image=` in
   `ps5-install.txt` and get the boot files: the kernel and the installer
   from `ghcr.io/eseiker/ps5-boot` (`boot=` picks a tag). `wifi_ssid=`
   and `wifi_psk=` lines are optional; otherwise PS5 OS's Wi-Fi is used.
3. Start Linux with ethernet or that Wi-Fi. After a 30 s
   countdown (turn the PS5 off to keep the SSD) it partitions the SSD,
   installs and boots the image. Progress is on screen and at
   `http://<the PS5's address>:8085/`, like the payload.

It only writes an SSD with no finished install. Start Linux rewrites the
installer's settings from `ps5-install.txt`, so taking out `dryrun=1` takes
effect without getting the boot files again. Linux cannot read `/data`: to
change `cmdline.txt` there, use the payload.

### Trying stage-1 and the installer

`ghcr.io/eseiker/ps5-boot` holds the boot files alone (`bzImage`,
`initrd.img`, `install.img`, `cmdline.txt`, `vram.txt`): `:latest` from
main, `:pr-<n>` from a pull request that changes `stage1/` or `install/`,
minutes after a push. The payload's "Boot files" writes the first three to
the stick and `/data/ps5-linux/`, keeping `cmdline.txt` and the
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
- Debian and other non-RPM bases (composefs backend, no
  `--bootloader=none`).
- Image signing.
- Finding the root when its label is not ours: stage-1 could try the GPT
  partition names, then any filesystem it can mount (ext4 or not) with
  something to boot (BLS entries, ostree or not, or a kernel in `/boot`).
  The payload keeps to `ps5root`, so it never writes a partition it didn't
  make.

## Credits

ps5-bootc only packages other people's work:

- [ps5-linux](https://github.com/ps5-linux) (theflow, c0w, resulknad and
  [contributors](https://github.com/ps5-linux/ps5-linux-loader#credits)):
  the kernel patches, image builder and helpers, IW620 driver, loader and
  logo.
- [ps5-payload-sdk](https://github.com/ps5-payload-dev/sdk) by
  john-tornblom, [ps5-rust](https://github.com/neokuze/ps5-rust) by
  neokuze, and the Rust crates in `payload/ps5-bootc/Cargo.lock`.
- [ps5-payload-manager](https://github.com/itsPLK/ps5-payload-manager) and
  [ps5-payloads-mirror](https://github.com/itsPLK/ps5-payloads-mirror) by
  itsPLK.
- [Universal Blue](https://universal-blue.org/), [Fedora](https://fedoraproject.org/),
  CentOS, [bootc](https://github.com/bootc-dev/bootc),
  [Open Gaming Collective](https://github.com/OpenGamingCollective),
  [Alpine Linux](https://alpinelinux.org/).

## License

This repository's code is [Apache-2.0](LICENSE). What it builds carries
the licenses of what is in it:

| Artifact | Licenses |
|---|---|
| `ps5-kernel*` images, `kernel-ps5*` RPMs | GPL-2.0-only |
| `ps5-platform` RPM (helpers, stage-1, installer) | helpers: none stated upstream; GPL-2.0, GPL-3.0, MIT, Apache-2.0, BSD and others; linux-firmware's |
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
to look for the boot files and pass pairings and firmware on to Linux.
Whether you may run any of this on your console depends on where you live
and the agreements you accepted.

Running it can void your warranty, get your console or account banned,
lose data, or damage hardware. The software is provided "as is", without
warranty of any kind (see sections 7 and 8 of the [license](LICENSE)).
