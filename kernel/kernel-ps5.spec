# Packs the tree that repack.sh writes into RPMs, so the package database
# knows the PS5 kernel. No compilation and no scriptlets: the image build
# installs these with dnf, then runs depmod and dracut itself.
#
# Built by kernel/rpm.sh, which defines:
#   rootfs      the repack.sh output (plus stage-1)
#   kver        the kernel release, as in /usr/lib/modules/<kver>
#   kversion    kver up to the first "-"
#   krelease    package release
#   *_list      file lists for each package
#
# kernel-ps5, -core and -modules follow the usual split of Fedora custom
# kernels (kernel-cachyos, kernel-16k): they provide the generic kernel
# names and conflict with nothing, so on their own they could sit next to
# a stock kernel. ps5-platform pins them, as asahi-platform-metapackage
# does on Fedora Asahi Remix: it conflicts with every other kernel and is
# protected from removal. A bootc image holds exactly one kernel, so the
# pin is what stops `dnf install` or `rpm-ostree install` from pulling the
# stock kernel back in.

%global debug_package %{nil}
%global _build_id_links none
%global __spec_install_post %{nil}
%global __os_install_post %{nil}
%global _binary_payload w6T0.zstdio

Name:           kernel-ps5
Version:        %{kversion}
Release:        %{krelease}
Summary:        PS5 Linux kernel %{kver}
License:        GPL-2.0-only
URL:            https://github.com/ps5-linux/ps5-linux-patches
AutoReqProv:    no
Requires:       kernel-ps5-core = %{version}-%{release}
Requires:       kernel-ps5-modules = %{version}-%{release}

%description
Linux kernel %{kver} with the PlayStation 5 patches from ps5-linux-patches.
This package pulls in the kernel and its modules.

%package core
Summary:        PS5 Linux kernel image %{kver}
AutoReqProv:    no
Provides:       kernel = %{version}
Provides:       kernel-core = %{version}
Provides:       kernel-uname-r = %{kver}
Provides:       kernel-core-uname-r = %{kver}
Requires:       kernel-ps5-modules = %{version}-%{release}

%description core
The kernel image, config and System.map for %{kver}.

%package modules
Summary:        Kernel modules for the PS5 Linux kernel %{kver}
AutoReqProv:    no
Provides:       kernel-modules = %{version}
Provides:       kernel-modules-core = %{version}
Provides:       kernel-modules-uname-r = %{kver}
Provides:       kernel-modules-core-uname-r = %{kver}
Requires:       kernel-ps5-core = %{version}-%{release}

%description modules
All kernel modules for %{kver}, including the out-of-tree IW620 wifi
driver. Fedora splits modules into -core, -modules and -extra by module
lists; this kernel has one module set, so one package provides all names.

%package -n ps5-platform
Summary:        PS5 platform pin, helpers and stage-1 boot image
# The ps5-linux-image helpers carry no license statement. Stage-1 holds
# our init (Apache-2.0), Alpine's busybox and kexec-tools (GPL-2.0-only),
# musl (MIT) and the compression libraries kexec links against.
License:        GPL-2.0-only AND MIT AND Apache-2.0 AND LicenseRef-Not-Stated
AutoReqProv:    no
Requires:       kernel-ps5 = %{version}-%{release}
# Every other kernel. A plain "Conflicts: kernel-core" would also match
# kernel-ps5-core, which provides that name, so each one excludes ours.
Conflicts:      (kernel without kernel-ps5-core)
Conflicts:      (kernel-core without kernel-ps5-core)
Conflicts:      (kernel-uname-r without kernel-ps5-core)
Conflicts:      (kernel-modules without kernel-ps5-modules)
Conflicts:      (kernel-modules-core without kernel-ps5-modules)
Conflicts:      kernel-uki-virt
# Headers for another kernel would make akmods and dkms build modules
# that cannot load. Drop this once there is a kernel-ps5-devel.
Conflicts:      kernel-devel

%description -n ps5-platform
Keeps the PS5 kernel as the only kernel in the package database, and ships
the PS5 wifi and Bluetooth helpers and the stage-1 initramfs that the PS5
loader starts from the FAT partition.

%prep

%build

%install
cp -a %{rootfs}/. %{buildroot}/
# Ghost files: written later by depmod and dracut in the image build.
touch %{buildroot}/usr/lib/modules/%{kver}/initramfs.img
mkdir -p %{buildroot}/etc/dnf/protected.d
echo ps5-platform > %{buildroot}/etc/dnf/protected.d/ps5-platform.conf

%files

%files core -f %{core_list}

%files modules -f %{modules_list}

%files -n ps5-platform -f %{platform_list}
%config(noreplace) /etc/dnf/protected.d/ps5-platform.conf
