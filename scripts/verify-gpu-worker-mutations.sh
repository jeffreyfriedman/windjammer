#!/bin/sh
# Mutation checks for the GPU worker's gates (design interp-gpu-worker.md §3.3): each mutation below breaks one
# control, and the named test must then fail. Run from the repository root (through the build slot on shared
# machines). Prints one line per mutation and exits non-zero if any mutation survives or does not apply.
set -u
C=crates/wj-gpu-worker
survivors=0
# mutate kill|spare FILE PERL-SUBSTITUTION TEST-ARGS... : apply, run, restore. `spare` marks a control another one
# backs up (the test must still pass: the other control holds).
mutate() {
    want=$1; file=$2; expr=$3; shift 3
    cp "$file" "$file.mutbak" || exit 2
    perl -0pi -e "$expr" "$file"
    if cmp -s "$file" "$file.mutbak"; then
        echo "NOT APPLIED  $file  $expr"
        mv "$file.mutbak" "$file"; survivors=$((survivors + 1)); return
    fi
    if cargo test -q -p wj-gpu-worker "$@" >/dev/null 2>&1; then r=passed; else r=failed; fi
    case "$want/$r" in
        kill/failed) echo "killed       $file  $expr  ($*)" ;;
        spare/passed) echo "spared (ok)  $file  $expr  ($*)" ;;
        *) echo "UNEXPECTED   $want $r  $file  $expr  ($*)"; survivors=$((survivors + 1)) ;;
    esac
    mv "$file.mutbak" "$file"
}
trap 'for f in $C/src/*.mutbak; do [ -e "$f" ] && mv "$f" "${f%.mutbak}"; done' EXIT INT TERM
# S1: a job file reached through a second link is read
mutate kill $C/src/spool.rs 's/ \|\| st\.st_nlink != 0//' --test worker s1_
# S1 (defence in depth, expected to be spared by the link check): open job files following symlinks
mutate spare $C/src/spool.rs 's/libc::O_RDONLY \| libc::O_NOFOLLOW \| libc::O_NONBLOCK/libc::O_RDONLY | libc::O_NONBLOCK/' --test worker s1_
# S2: results written by reopening out/ instead of through the descriptor opened at start
mutate kill $C/src/worker.rs 's/spool::write_file\(&sp\.out, &res,/spool::write_file(&spool::open_dir(\&root.join(OUT))?, \&res,/' --test worker s2_
# S3: a client bell that is a regular file is written
mutate kill $C/src/spool.rs 's/    if !is\(&stat\(&fd\)\?, libc::S_IFIFO\) \{\n        return Err/    if false {\n        return Err/' --test worker s3_
# C1: a cap admits one past its limit
mutate kill $C/src/kir.rs 's/if k\.ops\.len\(\) > caps\.max_ops/if k.ops.len() > caps.max_ops + 1/' --lib caps_fail_closed_at_the_limit
mutate kill $C/src/worker.rs 's/\*count > caps\.max_inflight_per_client/*count > caps.max_inflight_per_client + 1/' --test worker c1_one_client
# F1: device errors never stop the worker
mutate kill $C/src/worker.rs 's/\*errors \+= 1;/*errors = 0;/' --test worker f1_device_faults
# N1: an environment read in the worker
mutate kill $C/src/worker.rs 's/\z/\nfn _probe() -> Option<String> { std::env::var("X").ok() }\n/' --test worker n1_
# V1: a load outside its buffer passes validation
mutate kill $C/src/kir.rs 's/return Err\(Invalid::Bounds\("a load reads outside its buffer"\)\);/return Ok(());/' --lib out_of_bounds_loads
# F3: a job file that cannot be opened (mode 000, a socket) ends the worker
# two layers back each other (spool refuses an unreadable entry, the worker skips any take_file error): each alone is spared
mutate spare $C/src/spool.rs 's/Err\(_\) => return Ok\(Err\(Refused::NotAJobFile\)\),\n    \};/Err(e) => return Err(e),\n    };/' --test worker f3_
mutate spare $C/src/worker.rs 's/Err\(_\) \| Ok\(Err\(spool::Refused::NotAJobFile\)\) => continue,/Err(e) => return Err(e),\n                Ok(Err(spool::Refused::NotAJobFile)) => continue,/' --test worker f3_
# F3: a result that cannot be written (its name is a directory in out/) ends the worker
mutate kill $C/src/worker.rs 's/if spool::write_file\(&sp\.out, &res, &proto::encode_reply\(&reply, width\)\)\.is_ok\(\) \{/spool::write_file(\&sp.out, \&res, \&proto::encode_reply(\&reply, width))?;\n            {/' --test worker f3_
# F4: a timeout the client's own deadline caused counts as a device fault
mutate kill $C/src/worker.rs 's/DeviceError::Timeout => job\.deadline_ms as u64 >= caps\.max_job_ms,/DeviceError::Timeout => true,/' --test worker f4_client_caused
# F4: a timeout under the worker's own cap is not counted
mutate kill $C/src/worker.rs 's/DeviceError::Timeout => job\.deadline_ms as u64 >= caps\.max_job_ms,/DeviceError::Timeout => false,/' --test worker f4_a_timeout_under
echo "survivors: $survivors"
[ "$survivors" -eq 0 ]
