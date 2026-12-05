"""Read-only Linux upgrade discovery. Observations are not activation permission.

No GPU device is opened, no package command is run, and no client is stopped.
Incomplete visibility and transient process changes are reported, not hidden.
"""
import argparse
import json
import os
from pathlib import Path
import platform
import re
import shutil

PACKAGES = ("pacman", "apt-get", "dnf", "zypper", "nixos-rebuild",
            "rpm-ostree", "bootc", "xbps-install", "apk", "emerge")
MODULES = ("nvidia", "nvidia_modeset", "nvidia_drm", "nvidia_uvm",
           "nvidia_peermem", "nvidia_rs", "nvidia_rs_modeset",
           "nvidia_rs_drm", "nvidia_rs_modeset_bridge", "nvidia_rs_peermem")
DRM = re.compile(r"(?:card\d+|renderD\d+)\Z")
GPU_FD = re.compile(r"^/dev/(?:dri/|nvidia(?:-rs|[-0-9]|ctl|$))")


def read_text(path):
    try:
        return path.read_text().strip()
    except (OSError, UnicodeError):
        return None


def entries(path):
    try:
        return sorted(path.iterdir(), key=lambda p: p.name), "visible"
    except FileNotFoundError:
        return [], "missing"
    except OSError:
        return [], "inaccessible"


def link_name(path):
    try:
        return path.readlink().name
    except OSError:
        return None


def distro(root):
    # Treat os-release as data; do not source it.
    raw = read_text(root / "etc/os-release")
    if raw is None:
        raw = read_text(root / "usr/lib/os-release")
    result = {}
    for line in (raw or "").splitlines():
        key, sep, value = line.partition("=")
        if sep and key in ("ID", "ID_LIKE", "VERSION_ID"):
            result[key] = value.strip('"').strip("'")
    return result


def module_inventory(sysroot):
    nodes, visibility = entries(sysroot / "module")
    result = []
    for node in nodes:
        if node.name not in MODULES:
            continue
        holders, state = entries(node / "holders")
        result.append({"name": node.name, "refcnt": read_text(node / "refcnt"),
                       "holders": [p.name for p in holders],
                       "holder_visibility": state})
    return {"visibility": visibility, "loaded": result}


def drm_inventory(sysroot):
    nodes, visibility = entries(sysroot / "class/drm")
    result = []
    for node in nodes:
        if DRM.fullmatch(node.name):
            result.append({"node": node.name, "dev": read_text(node / "dev"),
                           "driver": link_name(node / "device/driver"),
                           "device_instance": link_name(node / "device"),
                           "vendor": read_text(node / "device/vendor"),
                           "device": read_text(node / "device/device"),
                           "boot_vga": read_text(node / "device/boot_vga")})
    return {"visibility": visibility, "nodes": result}


def client_inventory(proc):
    processes, state = entries(proc)
    examined = inaccessible = vanished = holders = gpu_fds = dmabuf_fds = 0
    for process in processes:
        if not process.name.isascii() or not process.name.isdecimal():
            continue
        descriptors, visibility = entries(process / "fd")
        if visibility != "visible":
            if visibility == "missing":
                vanished += 1
            else:
                inaccessible += 1
            continue
        examined += 1
        matched = False
        for descriptor in descriptors:
            try:
                target = str(descriptor.readlink())
            except FileNotFoundError:
                vanished += 1
                continue
            except OSError:
                inaccessible += 1
                continue
            if GPU_FD.match(target):
                matched = True
                gpu_fds += 1
            elif "dmabuf" in target.lower() and target.startswith(("anon_inode:", "/dmabuf")):
                matched = True
                dmabuf_fds += 1
        holders += int(matched)
    # No process names, command lines, fd paths, or identifiers are emitted.
    # Bind-mount aliases, namespaces, VMAs, leases and hidden clients may be
    # invisible. Even a completely readable /proc is not proof of quiescence.
    return {"visibility": state, "processes_examined": examined,
            "inaccessible_observations": inaccessible, "vanished_observations": vanished,
            "candidate_holder_processes": holders, "candidate_gpu_fds": gpu_fds,
            "candidate_dmabuf_fds": dmabuf_fds, "all_clients_accounted_for": False}


def discover(*, root=Path("/"), sysroot=Path("/sys"), proc=Path("/proc"),
             environ=None, which=shutil.which, uname=platform.uname):
    environ = os.environ if environ is None else environ
    info = uname()
    session_type = environ.get("XDG_SESSION_TYPE", "unknown").lower()
    if session_type not in ("wayland", "x11", "tty"):
        session_type = "unknown"
    packages = [name for name in PACKAGES if which(name)]
    return {
        "schema": 1, "os": info.system, "running_kernel": info.release,
        "architecture": info.machine, "distribution": distro(root),
        "package_commands_present": packages,
        "session_hint": session_type,
        "desktop_hint": environ.get("XDG_CURRENT_DESKTOP") or None,
        "init_hint": read_text(proc / "1/comm"),
        "lockdown_hint": read_text(sysroot / "kernel/security/lockdown"),
        "efi_visibility": entries(sysroot / "firmware/efi")[1],
        "modules": module_inventory(sysroot), "drm": drm_inventory(sysroot),
        "clients": client_inventory(proc),
        "blockers": ["adapter_not_qualified", "all_gpu_clients_not_verified",
                     "session_preservation_not_verified", "module_abi_and_signatures_not_verified",
                     "generation_artifacts_not_verified", "recovery_channel_not_verified",
                     "exclusive_system_transaction_not_verified"],
        "live_activation_supported": False,
    }


def main():
    argparse.ArgumentParser(description=__doc__).parse_args()
    print(json.dumps(discover(), indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
