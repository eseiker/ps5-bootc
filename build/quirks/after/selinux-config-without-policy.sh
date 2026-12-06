# shellcheck shell=bash
# bootc install takes /etc/selinux/config to mean SELinux and then fails on a
# missing policy; ALT Atomic ships the config without one.
if [ -f /etc/selinux/config ] && ! compgen -G '/etc/selinux/*/policy/policy.*' >/dev/null; then
    rm /etc/selinux/config
fi
