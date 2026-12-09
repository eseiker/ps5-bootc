# For ALT (build/family-alt.sh): the files of kernel-ps5.spec's three
# packages in one, named the way ALT names its kernels. It conflicts with
# them, so apt swaps the stock kernel and its modules out.

%global debug_package %{nil}
%global _build_id_links none
%global __spec_install_post %{nil}
%global __os_install_post %{nil}
%global _binary_payload w6T0.zstdio

Name:           kernel-image-ps5
Version:        %{kversion}
Release:        %{krelease}
Summary:        PS5 Linux kernel %{kver}, helpers and psboot
# See kernel-ps5.spec.
License:        GPL-2.0-only AND MPL-2.0 AND MIT AND Apache-2.0 AND LicenseRef-Not-Stated
URL:            https://github.com/ps5-linux/ps5-linux-patches
AutoReqProv:    no
Provides:       kernel = %{version}
Conflicts:      kernel
Conflicts:      kernel-latest

%description
Linux kernel %{kver} with the PlayStation 5 patches from ps5-linux-patches,
its modules, the PS5 wifi and Bluetooth helpers and psboot from psboot-ps5,
which the installer and psbootctl put on the FAT partition.

%prep

%build

%install
cp -a %{rootfs}/. %{buildroot}/
touch %{buildroot}/usr/lib/modules/%{kver}/initramfs.img

%files -f %{core_list} -f %{modules_list} -f %{platform_list}
