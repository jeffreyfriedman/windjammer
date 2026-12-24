- **Effects and capabilities, stage E1** (ADR-0021): the compiler infers what each function may do (`fs.read`, `fs.write`,
  `net.connect`, `net.listen`, `env.read/write`, `process`, `time`, `random`, `console`, `ffi`, user `@effect`s) from one sink table;
  `wj explain-effects` shows the effects, the call chain to each sink and how it is checked; `wj check` reports WJ0040-WJ0044
  against `wj.toml [capabilities]` / `[policy]` and `@uses`/`@pure`; the interpreter enforces grants per host, path, variable
  and program (`--sandbox`, `--allow EFFECT=RESOURCE`; exit status 126, not catchable). Without a `[capabilities]` table
  `wj run` uses the local profile (files in the project directory + time/random/console) and ENFORCES it: a call outside it
  stops with exit status 126 and a message with the copy-paste fix (`WJ_CAPS=warn|off` are the explicit opt-outs; `wj new` templates ship
  a `[capabilities]` table or the commented lines to add). Spec chapter `docs/spec/effects.md`.
