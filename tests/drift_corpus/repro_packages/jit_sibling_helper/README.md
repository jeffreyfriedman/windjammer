# jit_sibling_helper

Every mode prints `400`: the tree walker, the closure engine (`--no-jit`) and the compiled build. With machine code on (the
default interpreted run) the program stops with `can't resolve symbol wj_floor_div_..`: a hot function goes into the
machine-code module together with the helper it calls, and here the helper of a sibling file never gets there. It needs two
files, so it is a package and not a row of the corpus. Owner: interpreter. Gate:
`tests/drift_gap_programs_test.rs`.
