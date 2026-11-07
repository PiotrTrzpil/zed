# Sourced by this fork's build scripts (install-main, run-experimental, prune-test-builds),
# which build only into a target directory on an external disk, so no build data lands on
# the system drive. The directory is set in the gitignored .cargo/config.local.toml:
#
#   [build]
#   target-dir = "/Volumes/<disk>/zed/target"
#
# Sets $target_dir, or exits when it isn't configured or its disk isn't mounted.

# The env var would override the config for these scripts only, while plain cargo and
# rust-analyzer kept building wherever the config points.
if [ -n "${CARGO_TARGET_DIR:-}" ]; then
    echo "CARGO_TARGET_DIR is set; unset it and configure the target directory in .cargo/config.local.toml." >&2
    exit 1
fi

if [ ! -f .cargo/config.local.toml ]; then
    echo "No .cargo/config.local.toml; create it with a target directory on an external disk:" >&2
    printf '\n  [build]\n  target-dir = "/Volumes/<disk>/zed/target"\n\n' >&2
    exit 1
fi

target_dir="$(cargo metadata --format-version 1 --no-deps --offline | jq -r .target_directory)"

# The parent must already exist: when the disk isn't mounted, /Volumes/<disk> is missing and
# cargo can't create it, so nothing falls back to the system drive.
target_parent="$(dirname "$target_dir")"
case "$target_dir" in
    /Volumes/*) ;;
    *)
        echo "The target directory $target_dir isn't on an external disk (/Volumes/...)." >&2
        exit 1
        ;;
esac
if [ ! -d "$target_parent" ]; then
    echo "$target_parent doesn't exist; is the external disk mounted?" >&2
    exit 1
fi
case "$(df -P "$target_parent" | awk 'NR == 2 { print $6 }')" in
    /Volumes/*) ;;
    *)
        echo "$target_parent is on the system drive, not a mounted external disk." >&2
        exit 1
        ;;
esac
unset target_parent
