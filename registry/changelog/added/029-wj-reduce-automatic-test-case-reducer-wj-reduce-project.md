- **`wj reduce`**: automatic test-case reducer. `wj reduce PROJECT --oracle <rustc-error E0308[:regex]|panic|miscompile|cmd '...'> -o OUT`
  shrinks a failing multi-file project (hierarchical delta debugging over files, items, statements, match arms, fields,
  parameters, generics, attributes; literals for expressions) while `wj check` stays in the original diagnostic class
  and the oracle holds, then anonymizes identifiers, strings, comments and paths and re-checks the oracle on the
  output. Parallel (`--jobs`), cached, resumable, deterministic (`--seed`), never prints input source. See
  `src/reduce/MODULE.md`.
