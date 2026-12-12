# asahi-platform conflicts with every other kernel, so dnf never pulls the stock one back in.

%global debug_package %{nil}
%global _build_id_links none
%global __spec_install_post %{nil}
%global __os_install_post %{nil}
%global _binary_payload w6T0.zstdio

Name:           kernel-asahi
Version:        %{kversion}
Release:        %{krelease}
Summary:        Apple Silicon Linux kernel %{kver}
License:        GPL-2.0-only
URL:            https://github.com/AsahiLinux/linux
AutoReqProv:    no
Requires:       kernel-asahi-core = %{version}-%{release}
Requires:       kernel-asahi-modules = %{version}-%{release}

%description
Asahi Linux's kernel %{kver} for Apple Silicon Macs, with Fedora Asahi
Remix's 16K page config. Unofficial: not made or endorsed by Asahi Linux
or Fedora.

%package core
Summary:        Apple Silicon Linux kernel image %{kver}
AutoReqProv:    no
Provides:       kernel = %{version}
Provides:       kernel-core = %{version}
Provides:       kernel-uname-r = %{kver}
Provides:       kernel-core-uname-r = %{kver}
Requires:       kernel-asahi-modules = %{version}-%{release}

%description core
The kernel image, config and System.map for %{kver}.

%package modules
Summary:        Kernel modules for the Apple Silicon Linux kernel %{kver}
AutoReqProv:    no
Provides:       kernel-modules = %{version}
Provides:       kernel-modules-core = %{version}
Provides:       kernel-modules-extra = %{version}
Provides:       kernel-modules-uname-r = %{kver}
Provides:       kernel-modules-core-uname-r = %{kver}
Requires:       kernel-asahi-core = %{version}-%{release}

%description modules
All kernel modules and device trees for %{kver}.

%package -n asahi-platform
Summary:        Apple Silicon kernel pin
License:        Apache-2.0
AutoReqProv:    no
Requires:       kernel-asahi = %{version}-%{release}
# Plain "Conflicts: kernel-core" would match kernel-asahi-core too.
Conflicts:      (kernel without kernel-asahi-core)
Conflicts:      (kernel-core without kernel-asahi-core)
Conflicts:      (kernel-uname-r without kernel-asahi-core)
Conflicts:      (kernel-modules without kernel-asahi-modules)
Conflicts:      (kernel-modules-core without kernel-asahi-modules)
Conflicts:      kernel-16k
Conflicts:      kernel-16k-core
Conflicts:      kernel-uki-virt
# Would make akmods/dkms build for another kernel.
Conflicts:      kernel-devel
# Writes m1n1 and U-Boot over psboot's on the ESP.
Conflicts:      update-m1n1

%description -n asahi-platform
Keeps the Apple Silicon kernel as the only kernel in the package database.

%prep

%build

%install
cp -a %{rootfs}/. %{buildroot}/
# Ghost files: written later by depmod and dracut in the image build.
touch %{buildroot}/usr/lib/modules/%{kver}/initramfs.img
mkdir -p %{buildroot}/etc/dnf/protected.d
echo asahi-platform > %{buildroot}/etc/dnf/protected.d/asahi-platform.conf

%files

%files core -f %{core_list}

%files modules -f %{modules_list}

%files -n asahi-platform -f %{platform_list}
%config(noreplace) /etc/dnf/protected.d/asahi-platform.conf
