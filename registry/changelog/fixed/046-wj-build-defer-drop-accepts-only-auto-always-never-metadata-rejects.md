- `wj build --defer-drop` accepts only auto/always/never; `--metadata` rejects malformed `NAME=PATH` and missing paths;
  `wj new` rejects invalid package names (with a suggestion); `wj add --path` rejects a missing path;
  `wj validate-wjsl` rejects text that is not WJSL; `wj stats --verbose` shows per-code details; `wj docs` explains
  which search term matched nothing.
