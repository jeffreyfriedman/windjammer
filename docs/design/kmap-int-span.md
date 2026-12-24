---
status: current
last_verified: ca1f45d5b3d3
---
# KMap: form the typed array before the table grows

## Problem
A hashed map with integer keys in `0..n` filled in scattered order starts as a hashbrown table. It condensed to an
array only when `max < 2 * len`, so a scattered 1M-key kernel grew the table to 524288 entries first (about 58 times
the last-level cache misses of the typed array). `spread()` reserving `len + 1` does not help: that path
starts at length 1.

## Rule
A typed array (`IntDense`: 8 bytes and one bit a slot) is no larger than the table (about 100 bytes an entry) at up to
`INT_SPAN = 12` slots an entry. So the table-to-typed-array check (`condense`, run at each power-of-two length) and the
typed array's own growth check use `int_fits(max, len) = max < max(12 * len, 16)`. The array of entries (64 bytes a
slot) keeps `dense_fits` (2 slots an entry).

For keys `0..n` in scattered order the table now condenses at the first power of two with `max < 12 * len`: 32768
entries for n = 300007, 131072 for n = 1M, instead of 262144 and 524288.

Because a typed array may now be sparse, `demote()` (typed array back to entries) picks the array of entries only when
`dense_fits`, else a table, so an operation it cannot serve never builds a store larger than a table.

## Bound
Table growth for such a map stops at the first power of two `>= max / 12`, i.e. at most 1/6 of the 2n the old rule needed.

## Test
`scattered_int_keys_do_not_grow_the_table_to_half_their_count` counts the table's peak length in the `cfg(test)` field `table_peak`
(and the least-key scan count in the `cfg(test)` counter on `Least`), not time. `a_sparse_typed_array_demotes_to_a_table` covers the demote rule.
