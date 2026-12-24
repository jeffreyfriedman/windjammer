- **Some rustc errors now translate to a different `WJ` code.** `E0502`, `E0503` and `E0505` are `WJ0016` (they were `WJ0008`, `WJ0008` and
  `WJ0160`), `E0596` is `WJ0008` (was `WJ0004`) and `E0597` is `WJ0022` (was `WJ0160`). The translation reads `registry/diagnostics/`, the
  one list of codes, instead of an older table. 30 rustc codes that had no translation there have one now, such as `E0277` (`WJ0017`) and `E0599`
  (`WJ0015`). Scripts that match on the old codes need the new ones.
