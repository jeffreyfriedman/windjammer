#!/usr/bin/env bash
# Codegen equivalence gate: a refactor must not change one byte of emitted Rust (docs/testing/INVARIANTS.md,
# "Heavy, opt-in tools"). Run it on a branch that moves or decomposes code under src/codegen, src/ir or src/analyzer.
#
#   scripts/codegen_equiv.sh [BASE]     BASE: commit to compare with (default: WJ_RATCHET_BASE, the merge-base)
#   scripts/codegen_equiv.sh --selftest one compiler against itself agrees, and four planted differences are caught
#
#   WJ_EQUIV_BASE_BIN, WJ_EQUIV_HEAD_BIN   use these `wj` binaries instead of building
#   WJ_EQUIV_ONLY='regex'                  only inputs whose path matches (a scoped run says so in its last line)
#   WJ_EQUIV_JOBS=N                        parallel workers (default: CPU count, at most 8)
#   WJ_EQUIV_REPORT=FILE                   write one line per input: verdict, exit codes, lines of Rust, path
#
# Corpus: every tracked .wj file under tests/ and examples/ (golden fixtures included), the same files for both
# compilers. Each is built alone with `wj build --no-cargo`. Programs that do not build count too: both compilers must
# give the same exit code. Every worker has its own copy of the corpus per compiler and builds one input at a time in it, so no
# build sees another's cache half written.
# Exit: 0 identical, 1 a difference (or a corpus too small to prove anything), 2 usage or build error.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
repo=$PWD
selftest=0
[ "${1:-}" = "--selftest" ] && { selftest=1; shift; }
. scripts/lib/ratchet-base.sh
base=${1:-${WJ_RATCHET_BASE:-}}
[ $selftest = 1 ] && base=HEAD
[ -n "$base" ] || { echo "codegen_equiv: no BASE given and no merge-base found" >&2; exit 2; }
base=$(git rev-parse --verify --quiet "$base^{commit}") || { echo "codegen_equiv: unknown commit: $1" >&2; exit 2; }

work=$(mktemp -d "${TMPDIR:-/tmp}/wj-codegen-equiv.XXXXXX")
cleanup() {
  git -C "$repo" worktree remove --force "$work/base" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

target=${CARGO_TARGET_DIR:-$repo/target}
head_bin=${WJ_EQUIV_HEAD_BIN:-}
base_bin=${WJ_EQUIV_BASE_BIN:-}
if [ -z "$head_bin" ]; then
  cargo build --locked --bin wj -q || exit 2
  head_bin=$target/debug/wj
fi
if [ $selftest = 1 ]; then
  base_bin=$head_bin
elif [ -z "$base_bin" ]; then
  git worktree add -q --detach "$work/base" "$base"
  # its own target directory: the two compilers never overwrite each other
  (cd "$work/base" && CARGO_TARGET_DIR="$target/codegen-equiv-base" cargo build --locked --bin wj -q) || exit 2
  base_bin=$target/codegen-equiv-base/debug/wj
fi

rc=0
python3 -I - "$repo" "$work" "$base_bin" "$head_bin" "$selftest" <<'PY' || rc=$?
import concurrent.futures, os, re, shutil, signal, subprocess, sys

repo, work, base_bin, head_bin, selftest = sys.argv[1:6]
selftest = selftest == "1"
for sig in (signal.SIGINT, signal.SIGTERM):
    signal.signal(sig, lambda *_: os._exit(130))  # at once: a plain exit would wait for every worker
only = os.environ.get("WJ_EQUIV_ONLY", "")
jobs = int(os.environ.get("WJ_EQUIV_JOBS", "0")) or min(8, os.cpu_count() or 1)
SELFTEST_ONLY = r"^tests/conformance_programs/[0-9]*5_"

files = subprocess.run(["git", "ls-files", "-z", "--", "tests", "examples"], cwd=repo, check=True,
                       capture_output=True).stdout.decode().split("\0")
everything = sorted(f for f in files if f.endswith(".wj"))
pattern = SELFTEST_ONLY if selftest else only
corpus = [f for f in everything if re.search(pattern, f)] if pattern else everything
if not corpus:
    sys.exit("codegen_equiv: the corpus is empty, nothing was compared")

snapshot = os.path.join(work, "corpus.tar")
subprocess.run(["git", "archive", "-o", snapshot, "HEAD"], cwd=repo, check=True)


def pristine(side, worker):
    root = os.path.join(work, f"{side}{worker}")
    os.makedirs(root)
    subprocess.run(["tar", "-xf", snapshot, "-C", root], check=True)
    return root


def build(binary, root, source, out):
    """Exit code and {relative path: bytes} of the Rust that `binary` emits for `source`."""
    shutil.rmtree(out, ignore_errors=True)
    cmd = [binary, "build", source, "--output", out, "--no-cargo", "--no-lint", "--quiet"]
    try:
        code = subprocess.run(cmd, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL, timeout=300).returncode
    except subprocess.TimeoutExpired:
        code = "timeout"
    emitted = {}
    for d, _, names in os.walk(out):
        for n in names:
            if n.endswith(".rs"):
                with open(os.path.join(d, n), "rb") as f:
                    # the scratch root is the one thing that differs between the two builds by construction
                    emitted[os.path.relpath(os.path.join(d, n), out)] = f.read().replace(root.encode(), b"<root>")
    shutil.rmtree(out, ignore_errors=True)
    return code, emitted


def judge(a, b):
    """What differs between two (exit code, files) results; empty when nothing does."""
    (code_a, a), (code_b, b) = a, b
    why = [f"exit code {code_a} -> {code_b}"] if code_a != code_b else []
    why += [f"{f}: only from the base" for f in sorted(a.keys() - b.keys())]
    why += [f"{f}: only from the head" for f in sorted(b.keys() - a.keys())]
    for f in sorted(a.keys() & b.keys()):
        if a[f] != b[f]:
            x, y = (t[f].decode(errors="replace").split("\n") for t in (a, b))
            n = next((i for i, (p, q) in enumerate(zip(x, y)) if p != q), min(len(x), len(y)))
            at = [t[n] if n < len(t) else "<end>" for t in (x, y)]
            why.append(f"{f}:{n + 1}\n      base: {at[0]}\n      head: {at[1]}")
    return why


def worker(k, keep):
    """Builds every jobs-th input with both compilers; one row per input."""
    roots = [pristine("a", k), pristine("b", k)]
    rows = []
    for source in corpus[k::jobs]:
        a, b = (build(binary, root, source, os.path.join(root, ".equiv-out"))
                for binary, root in zip((base_bin, head_bin), roots))
        rows.append((source, a[0], b[0], len(a[1]), sum(v.count(b"\n") for v in a[1].values()), judge(a, b),
                     (a, b) if keep else None))
    for root in roots:
        shutil.rmtree(root, ignore_errors=True)
    return rows


def compare(keep=False):
    with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
        return sorted((r for rows in pool.map(lambda k: worker(k, keep), range(jobs)) for r in rows), key=lambda r: r[0])


if selftest:
    rows = compare(keep=True)
    built = [r for r in rows if r[1] == 0 and r[3] > 0]
    bad = [r[0] for r in rows if r[5]]
    if bad or len(built) < 5:
        sys.exit(f"codegen_equiv selftest: a compiler differs from itself on {bad}, or too few programs built ({len(built)})")
    for source, *_, (a, (code, emitted)) in built:
        f = max(emitted, key=lambda n: len(emitted[n]))
        flipped = emitted[f][:-1] + bytes([emitted[f][-1] ^ 1])
        plants = {
            "one changed byte": (code, {**emitted, f: flipped}),
            "one lost file": (code, {n: t for n, t in emitted.items() if n != f}),
            "one extra file": (code, {**emitted, "planted.rs": b""}),
            "a changed exit code": (1, emitted),
        }
        missed = [kind for kind, b in plants.items() if not judge(a, b)]
        if missed:
            sys.exit(f"codegen_equiv selftest: planted in {source}, not caught: {missed}")
    print(f"codegen_equiv selftest: ok ({len(rows)} programs agree with themselves; 4 planted differences caught in each of {len(built)})")
    sys.exit(0)

rows = compare()
differ = [r for r in rows if r[5]]
built = [r for r in rows if r[1] == 0 and r[3] > 0]
if os.environ.get("WJ_EQUIV_REPORT"):
    with open(os.environ["WJ_EQUIV_REPORT"], "w") as f:
        for source, a, b, _, lines, why, _ in rows:
            f.write(f"{'DIFF' if why else 'same'}\t{a}\t{b}\t{lines}\t{source}\n")
for source, _, _, _, _, why, _ in differ[:40]:
    print(f"DIFF {source}")
    for w in why[:5]:
        print(f"    {w}")
if len(differ) > 40:
    print(f"... and {len(differ) - 40} more")
print(f"codegen_equiv: {len(rows)} inputs{f' of {len(everything)} (scoped)' if only else ''}, {len(built)} build and emit Rust, "
      f"{sum(r[4] for r in rows)} lines compared, {len(differ)} differ")
timeouts = [r[0] for r in rows if "timeout" in (r[1], r[2])]
if timeouts:
    print(f"codegen_equiv: timed out, so not compared: {timeouts}")
if not only and len(built) * 2 < len(rows):
    sys.exit("codegen_equiv: fewer than half of the inputs build, so this run proves little")
sys.exit(1 if differ or timeouts or not built else 0)
PY
exit $rc
