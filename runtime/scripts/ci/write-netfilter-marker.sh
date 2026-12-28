#!/usr/bin/env bash
# Write the libkrunfw Docker-netfilter marker.
#
# Run only AFTER `check-docker-netfilter-config.py --built <config>` has passed.
# The marker is how the runtime, supervisor and shim learn that the installed
# firmware supports Docker bridge networking (see runtime/crates/runtime/src/
# firmware.rs, NETFILTER_MARKER). Its content is the kernel version, taken from
# the built `.config` header so it always matches what was actually compiled.
#
# Also writes the eBPF kernel-sensor marker `libkrunfw.activity-ebpf`
# (firmware.rs EBPF_MARKER), after check-activity-ebpf-config.py --built has
# passed. A marker path ending in `activity-ebpf` gets a second line,
# `overlay-revision=<N>`: the revision of the overlay the kernel was built
# with (enable-activity-ebpf.py, OVERLAY_REVISION). The runtime refuses the
# kernel sensor on a firmware whose marker has no such line or a lower
# revision than it needs (firmware.rs, EBPF_OVERLAY_REVISION).
#
# Usage: write-netfilter-marker.sh <built-kernel-.config> <marker-path>
set -euo pipefail

CONFIG="${1:?usage: write-netfilter-marker.sh <built-kernel-.config> <marker-path>}"
MARKER="${2:?usage: write-netfilter-marker.sh <built-kernel-.config> <marker-path>}"

# Header looks like: "# Linux/arm64 6.12.76 Kernel Configuration"
VERSION="$(sed -n 's|^# Linux/[^ ]* \([0-9][^ ]*\) Kernel Configuration$|\1|p' "${CONFIG}" | head -n1)"
if [ -z "${VERSION}" ]; then
    echo "ERROR: cannot read the kernel version from ${CONFIG}" >&2
    exit 1
fi

case "$(basename "${MARKER}")" in
*activity-ebpf)
    HERE="$(cd "$(dirname "$0")" && pwd)"
    REVISION="$(python3 "${HERE}/enable-activity-ebpf.py" --revision)"
    case "${REVISION}" in
    '' | *[!0-9]*)
        echo "ERROR: cannot read the overlay revision from enable-activity-ebpf.py" >&2
        exit 1
        ;;
    esac
    printf '%s\noverlay-revision=%s\n' "${VERSION}" "${REVISION}" > "${MARKER}"
    echo "==> wrote ${MARKER} (kernel ${VERSION}, overlay revision ${REVISION})"
    ;;
*)
    printf '%s\n' "${VERSION}" > "${MARKER}"
    echo "==> wrote ${MARKER} (kernel ${VERSION})"
    ;;
esac
