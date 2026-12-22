# Shared by the GPU verify scripts (POSIX sh; source it). Killing a job's whole tree on every OS.
#
# on_windows: true under Git Bash, MSYS or Cygwin. There a native Windows process (cargo.exe, rustc, a test binary)
# belongs to no POSIX process group, so a group kill reaches only the MSYS processes; `taskkill /T` walks the native
# parent links instead.
on_windows() {
    case "$(uname -s 2>/dev/null)" in
        MINGW*|MSYS*|CYGWIN*) return 0 ;;
        *) return 1 ;;
    esac
}

# kill_tree PID [SIG]: kill the job PID (started under `set -m`, so its process group id is PID) with everything under
# it: on Windows first the native tree (`taskkill /T /F` on PID's Windows pid), then the POSIX group, else PID alone.
kill_tree() {
    kt_pid=$1
    kt_sig=${2:-TERM}
    if on_windows; then
        kt_win=$(cat "/proc/$kt_pid/winpid" 2>/dev/null)
        [ -n "$kt_win" ] && taskkill //T //F //PID "$kt_win" >/dev/null 2>&1
    fi
    kill -"$kt_sig" -- "-$kt_pid" 2>/dev/null || kill -"$kt_sig" "$kt_pid" 2>/dev/null
}
