#!/bin/sh
# Mutation checks for the GPU worker's gates (design interp-gpu-worker.md §3.3): each mutation below breaks one
# control, and the named test must then fail. Run from the repository root (through the build slot on shared
# machines). Prints one line per mutation and exits non-zero if any mutation survives or does not apply.
set -u
SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
. "$SCRIPT_DIR/lib/test-count.sh"
TMPF=$(mktemp "${TMPDIR:-/tmp}/gpu-worker-mut.XXXXXX") || exit 2
C=crates/wj-gpu-worker
survivors=0
notrun=0
# Mutants whose file is compiled only on Unix (`#[cfg(unix)] pub mod` in src/lib.rs): on Windows no test can reach
# them, so they are reported as UNIX-ONLY there instead of NOT RUN. Linux and macOS run every mutant. A mutant is
# skipped only when it is listed here AND its file really is Unix-only, so a new mutant runs everywhere until it is
# added, and a listed mutant on a portable file is an error on every OS.
UNIX_ONLY="s1-second-link s1-nofollow s2-reopen-out s3-bell-regular-file c1-inflight f1-errors-reset n1-env-read
f3-spool-unopenable f3-worker-skip f3-result-unwritable f4-client-deadline f4-own-cap"
UNIX_FILES=$(tr -d '\r' < $C/src/lib.rs | awk '/^#\[cfg\(unix\)\]$/ {u=1; next} u && /^pub mod / {sub(/;$/, "", $3); print "'"$C"'/src/" $3 ".rs"} {u=0}')
case "${WJ_MUT_WINDOWS:-}$(uname -s 2>/dev/null)" in 1*|*MINGW*|*MSYS*|*CYGWIN*) ON_WINDOWS=1 ;; *) ON_WINDOWS=0 ;; esac
seen=" "
unixonly=0
# mutate kill|spare ID FILE PERL-SUBSTITUTION TEST-ARGS... : apply, run, restore. `spare` marks a control another one
# backs up (the test must still pass: the other control holds).
mutate() {
    want=$1; id=$2; file=$3; expr=$4; shift 4
    seen="$seen$id "
    case " $(echo $UNIX_ONLY) " in *" $id "*)
        case "
$UNIX_FILES
" in *"
$file
"*) ;; *)
            echo "MISLISTED    $id: on the Unix-only list, but $file is not #[cfg(unix)] in $C/src/lib.rs"; survivors=$((survivors + 1)); return ;;
        esac
        if [ "$ON_WINDOWS" = 1 ]; then
            echo "UNIX-ONLY    $id: $file is #[cfg(unix)] in $C/src/lib.rs, no Windows test can reach it"; unixonly=$((unixonly + 1)); return
        fi ;;
    esac
    cp "$file" "$file.mutbak" || exit 2
    perl -0pi -e "$expr" "$file"
    if cmp -s "$file" "$file.mutbak"; then
        echo "NOT APPLIED  $file  $expr"
        mv "$file.mutbak" "$file"; survivors=$((survivors + 1)); return
    fi
    if cargo test -q -p wj-gpu-worker "$@" >"$TMPF" 2>&1; then r=passed; else r=failed; fi
    # a run that executed 0 tests (filter matched nothing / compiled out) proves nothing either way
    if [ "$r" = passed ] && [ "$(tc_sum "$TMPF")" -eq 0 ]; then
        echo "NOT RUN (tests compiled out)  $file  $expr  ($*)"; notrun=$((notrun + 1)); mv "$file.mutbak" "$file"; return
    fi
    case "$want/$r" in
        kill/failed) echo "killed       $file  $expr  ($*)" ;;
        spare/passed) echo "spared (ok)  $file  $expr  ($*)" ;;
        *) echo "UNEXPECTED   $want $r  $file  $expr  ($*)"; survivors=$((survivors + 1)) ;;
    esac
    mv "$file.mutbak" "$file"
}
trap 'rm -f "$TMPF"; for f in $C/src/*.mutbak; do [ -e "$f" ] && mv "$f" "${f%.mutbak}"; done' EXIT INT TERM
# S1: a job file reached through a second link is read
mutate kill s1-second-link $C/src/spool.rs 's/ \|\| st\.st_nlink != 0//' --test worker s1_
# S1 (defense in depth, expected to be spared by the link check): open job files following symlinks
mutate spare s1-nofollow $C/src/spool.rs 's/libc::O_RDONLY \| libc::O_NOFOLLOW \| libc::O_NONBLOCK/libc::O_RDONLY | libc::O_NONBLOCK/' --test worker s1_
# S2: results written by reopening out/ instead of through the descriptor opened at start
mutate kill s2-reopen-out $C/src/worker.rs 's/spool::write_file\(&sp\.out, &res,/spool::write_file(&spool::open_dir(\&root.join(OUT))?, \&res,/' --test worker s2_
# S3: a client bell that is a regular file is written
mutate kill s3-bell-regular-file $C/src/spool.rs 's/    if !is\(&stat\(&fd\)\?, libc::S_IFIFO\) \{\r?\n        return Err/    if false {\n        return Err/' --test worker s3_
# C1: a cap admits one past its limit
mutate kill c1-max-ops $C/src/kir.rs 's/if k\.ops\.len\(\) > caps\.max_ops/if k.ops.len() > caps.max_ops + 1/' --lib caps_fail_closed_at_the_limit
mutate kill c1-inflight $C/src/worker.rs 's/\*count > caps\.max_inflight_per_client/*count > caps.max_inflight_per_client + 1/' --test worker c1_one_client
# F1: device errors never stop the worker
mutate kill f1-errors-reset $C/src/worker.rs 's/\*errors \+= 1;/*errors = 0;/' --test worker f1_device_faults
# N1: an environment read in the worker
mutate kill n1-env-read $C/src/worker.rs 's/\z/\nfn _probe() -> Option<String> { std::env::var("X").ok() }\n/' --test worker n1_
# V1: a load outside its buffer passes validation
mutate kill v1-load-bounds $C/src/kir.rs 's/return Err\(Invalid::Bounds\("a load reads outside its buffer"\)\);/return Ok(());/' --lib out_of_bounds_loads
# F3: a job file that cannot be opened (mode 000, a socket) ends the worker
# two layers back each other (spool refuses an unreadable entry, the worker skips any take_file error): each alone is spared
mutate spare f3-spool-unopenable $C/src/spool.rs 's/Err\(_\) => return Ok\(Err\(Refused::NotAJobFile\)\),\r?\n    \};/Err(e) => return Err(e),\n    };/' --test worker f3_
mutate spare f3-worker-skip $C/src/worker.rs 's/Err\(_\) \| Ok\(Err\(spool::Refused::NotAJobFile\)\) => continue,/Err(e) => return Err(e),\n                Ok(Err(spool::Refused::NotAJobFile)) => continue,/' --test worker f3_
# F3: a result that cannot be written (its name is a directory in out/) ends the worker
mutate kill f3-result-unwritable $C/src/worker.rs 's/if spool::write_file\(&sp\.out, &res, &proto::encode_reply\(&reply, width\)\)\.is_ok\(\) \{/spool::write_file(\&sp.out, \&res, \&proto::encode_reply(\&reply, width))?;\n            {/' --test worker f3_
# F4: a timeout the client's own deadline caused counts as a device fault
mutate kill f4-client-deadline $C/src/worker.rs 's/DeviceError::Timeout => job\.deadline_ms as u64 >= caps\.max_job_ms,/DeviceError::Timeout => true,/' --test worker f4_client_caused
# F4: a timeout under the worker's own cap is not counted
mutate kill f4-own-cap $C/src/worker.rs 's/DeviceError::Timeout => job\.deadline_ms as u64 >= caps\.max_job_ms,/DeviceError::Timeout => false,/' --test worker f4_a_timeout_under
for id in $UNIX_ONLY; do
    case "$seen" in *" $id "*) ;; *) echo "STALE        $id: on the Unix-only list but no mutant has that id"; survivors=$((survivors + 1)) ;; esac
done
echo "survivors: $survivors  not run: $notrun  unix-only (skipped on Windows): $unixonly"
[ "$survivors" -eq 0 ] || exit 1
[ "$notrun" -eq 0 ] || exit 3
