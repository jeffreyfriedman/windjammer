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
# mutate kill|spare FILE PERL-SUBSTITUTION TEST-ARGS... : apply, run, restore. `spare` marks a control another one
# backs up (the test must still pass: the other control holds).
mutate() {
    want=$1; file=$2; expr=$3; shift 3
    cp "$file" "$file.mutbak" || exit 2
    perl -0pi -e "$expr" "$file"
    if cmp -s "$file" "$file.mutbak"; then
        echo "NOT APPLIED  $file  $expr"
        mv "$file.mutbak" "$file"; touch "$file"; survivors=$((survivors + 1)); return
    fi
    if cargo test -q -p wj-gpu-worker "$@" >"$TMPF" 2>&1; then r=passed; else r=failed; fi
    # a run that executed 0 tests (filter matched nothing / compiled out) proves nothing either way
    if [ "$r" = passed ] && [ "$(tc_sum "$TMPF")" -eq 0 ]; then
        echo "NOT RUN (tests compiled out)  $file  $expr  ($*)"; notrun=$((notrun + 1)); mv "$file.mutbak" "$file"; touch "$file"; return
    fi
    case "$want/$r" in
        kill/failed) echo "killed       $file  $expr  ($*)" ;;
        spare/passed) echo "spared (ok)  $file  $expr  ($*)" ;;
        *) echo "UNEXPECTED   $want $r  $file  $expr  ($*)"; survivors=$((survivors + 1)) ;;
    esac
    # a restored file must be newer than the mutant's build, or cargo keeps the mutant
    mv "$file.mutbak" "$file"; touch "$file"
}
trap 'rm -f "$TMPF"; for f in $C/src/*.mutbak; do [ -e "$f" ] && mv "$f" "${f%.mutbak}"; done' EXIT INT TERM
# S1: a job file reached through a second link is read
mutate kill $C/src/spool.rs 's/ \|\| st\.st_nlink != 0//' --test worker s1_
# S1 (defense in depth, expected to be spared by the link check): open job files following symlinks
mutate spare $C/src/spool.rs 's/libc::O_RDONLY \| libc::O_NOFOLLOW \| libc::O_NONBLOCK/libc::O_RDONLY | libc::O_NONBLOCK/' --test worker s1_
# S2: results written by reopening out/ instead of through the descriptor opened at start
mutate kill $C/src/worker.rs 's/spool::write_file\(&sp\.out, &res,/spool::write_file(&spool::open_dir(\&root.join(OUT))?, \&res,/' --test worker s2_
# S3: a client bell that is a regular file is written
mutate kill $C/src/spool.rs 's/    if !is\(&stat\(&fd\)\?, libc::S_IFIFO\) \{\r?\n        return Err/    if false {\n        return Err/' --test worker s3_
# C1: a cap admits one past its limit
mutate kill $C/src/kir.rs 's/if k\.ops\.len\(\) > caps\.max_ops/if k.ops.len() > caps.max_ops + 1/' --lib caps_fail_closed_at_the_limit
mutate kill $C/src/worker.rs 's/\*count > caps\.max_inflight_per_client/*count > caps.max_inflight_per_client + 1/' --test worker c1_one_client
# F1: device errors never stop the worker
mutate kill $C/src/worker.rs 's/\*self\.errors \+= 1;/*self.errors = 0;/' --test worker f1_device_faults
# N1: an environment read in the worker
mutate kill $C/src/worker.rs 's/\z/\nfn _probe() -> Option<String> { std::env::var("X").ok() }\n/' --test worker n1_
# V1: a load outside its buffer passes validation
mutate kill $C/src/kir.rs 's/return Err\(Invalid::Bounds\("a load reads outside its buffer"\)\);/return Ok(());/' --lib out_of_bounds_loads
# F3: a job file that cannot be opened (mode 000, a socket) ends the worker
# two layers back each other (spool refuses an unreadable entry, the worker skips any take_file error): each alone is spared
mutate spare $C/src/spool.rs 's/Err\(_\) => return Ok\(Err\(Refused::NotAJobFile\)\),\r?\n    \};/Err(e) => return Err(e),\n    };/' --test worker f3_
mutate spare $C/src/worker.rs 's/Err\(_\) \| Ok\(Err\(spool::Refused::NotAJobFile\)\) => continue,/Err(e) => return Err(e),\n                Ok(Err(spool::Refused::NotAJobFile)) => continue,/' --test worker f3_
# F3: a result that cannot be written (its name is a directory in out/) ends the worker
mutate kill $C/src/worker.rs 's/if spool::write_file\(&sp\.out, &res, &proto::encode_reply\(&reply, width\)\)\.is_ok\(\) \{/spool::write_file(\&sp.out, \&res, \&proto::encode_reply(\&reply, width))?;\n            {/' --test worker f3_
# F4: a timeout the client's own deadline caused counts as a device fault
mutate kill $C/src/worker.rs 's/DeviceError::Timeout => deadline_ms as u64 >= self\.caps\.max_job_ms,/DeviceError::Timeout => true,/' --test worker f4_client_caused
# F4: a timeout under the worker's own cap is not counted
mutate kill $C/src/worker.rs 's/DeviceError::Timeout => deadline_ms as u64 >= self\.caps\.max_job_ms,/DeviceError::Timeout => false,/' --test worker f4_a_timeout_under
# Resident buffers. Namespace: a name is looked up under every client, for read and bind, then for release
mutate kill $C/src/residency.rs 's/self\.clients\.get\(client\)\?\.get\(&name\)\.copied\(\)/let _ = client; self.clients.values().find_map(|m| m.get(&name)).copied()/' --test worker one_client_cannot
mutate kill $C/src/residency.rs 's/self\.clients\.get_mut\(client\)/self.clients.iter_mut().find(|(_, m)| m.contains_key(&name)).map(|(_, m)| m)/' --test worker one_client_cannot
# Caps: bytes per client, buffers per client, bytes over all clients
mutate kill $C/src/residency.rs 's/if own > caps\.max_resident_bytes/if false/' --test worker resident_byte_cap
mutate kill $C/src/residency.rs 's/if count > caps\.max_resident_bufs/if false/' --test worker resident_buffer_count_cap
mutate kill $C/src/residency.rs 's/if total > caps\.max_resident_total_bytes/if false/' --test worker resident_total_cap
# Release: the device keeps the slot; the name stays held
mutate kill $C/src/residency.rs 's/        dev\.free\(h\.slot\);\n/        let _ = dev;\n/' --test worker a_release_frees
mutate kill $C/src/residency.rs 's/let Some\(h\) = mine\.remove\(&name\)/let Some(h) = mine.get(&name).copied()/' --test worker a_release_frees
# A departed client keeps its buffers
mutate kill $C/src/residency.rs 's/let keep = live\(client\);/let keep = live(client) || true;/' --test worker a_client_that_left
# Device loss: the names survive the destroyed device
mutate kill $C/src/worker.rs 's/            self\.dev\.reset\(\);\n/\n/' --test worker a_lost_device
# A failed run keeps the buffer it was writing
mutate kill $C/src/worker.rs 's/doomed\.extend\(/let _ = (/' --test worker a_failed_run
# Transport: a poll that finds no result removes the name anyway
mutate kill $C/src/spool.rs 's/if !matches!\(&opened, Err\(e\) if e\.kind\(\) == io::ErrorKind::NotFound\)/if true/' --lib polling_for_a_result
# A spool directory its group or others can write is served
mutate kill $C/src/spool.rs 's/if st\.st_mode & 0o022 != 0 \{/if false {/' --test worker a_spool_folder_others
mutate kill $C/src/spool.rs 's/st\.st_mode & 0o022/st.st_mode \& 0o002/' --test worker a_spool_folder_others
mutate kill $C/src/spool.rs 's/st\.st_mode & 0o022/st.st_mode \& 0o020/' --test worker a_spool_folder_others
mutate kill $C/src/worker.rs 's/\.recursive\(true\)\.mode\(0o700\)/.recursive(true).mode(0o755)/' --test worker a_spool_the_worker_makes
# Another user's FIFO passes for the client's bell
mutate kill $C/src/spool.rs 's/ && st\.st_uid == owner;/;/' --lib a_bell_of_another_user
# A failed look at a bell reads as "the client is gone": in the look, and in what the worker makes of it
mutate kill $C/src/spool.rs 's/Err\(_\) => Bell::Unknown,\r?\n    \}\r?\n\}/Err(_) => Bell::Gone,\n    }\n}/' --lib a_transient_open_error
mutate kill $C/src/worker.rs 's/!= Bell::Gone/== Bell::Listening/' --test worker a_bell_that_cannot_be_opened
# Epoch sync: names survive the slots the device dropped
mutate kill $C/src/residency.rs 's/if epoch != self\.epoch \{/if false {/' --test worker a_lost_device
# A written buffer is bound a second time
mutate kill $C/src/worker.rs 's/if b\.written && k\.bufs\.iter\(\)/if false \&\& k.bufs.iter()/' --test worker a_wrong_declaration
# A declaration that does not match the held buffer is bound: its kind, its length, a float's width
mutate kill $C/src/worker.rs 's/\(found\.1, found\.2\) != \(kind, len\)/found.2 != len/' --test worker a_declaration_of_the_other_kind
mutate kill $C/src/worker.rs 's/\(found\.1, found\.2\) != \(kind, len\)/found.1 != kind/' --test worker a_wrong_declaration
mutate kill $C/src/worker.rs 's/found\.0 != k\.width/false/' --test worker a_wrong_declaration
echo "survivors: $survivors  not run: $notrun"
[ "$survivors" -eq 0 ] || exit 1
[ "$notrun" -eq 0 ] || exit 3
