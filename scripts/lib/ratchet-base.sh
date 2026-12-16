#!/usr/bin/env bash
# Sourced. Exports WJ_RATCHET_BASE, the merge-base commit the ratchet guards (tests/ratchet_guard_test.rs and the
# *_do_not_grow tests) compare against. Honors a value already set; otherwise the merge-base with the first of
# origin/next/v0.50.0, backup/next/v0.50.0, origin/main that exists. Leaves it unset when none resolves (the guards
# then print a note and fall back to the ceiling files alone).
if [ -z "${WJ_RATCHET_BASE:-}" ]; then
  for ref in origin/next/v0.50.0 backup/next/v0.50.0 origin/main backup/main; do
    if b=$(git merge-base HEAD "$ref" 2>/dev/null); then WJ_RATCHET_BASE=$b; break; fi
  done
fi
[ -n "${WJ_RATCHET_BASE:-}" ] && export WJ_RATCHET_BASE
true
