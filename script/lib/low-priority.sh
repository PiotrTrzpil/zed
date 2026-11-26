# Sourced by this fork's build scripts (install-main, run-experimental), so a Zed build
# doesn't slow down whatever else is running. `low_priority <command>` runs the command
# (and every rustc and linker it starts) under the utility QoS clamp, which lowers its CPU
# and disk I/O priority, and at nice 10. It still uses every core when nothing else wants
# them, unlike the background clamp, which keeps it on the efficiency cores only.
low_priority() {
    taskpolicy -c utility nice -n 10 "$@"
}
