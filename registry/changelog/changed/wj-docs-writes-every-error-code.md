- **`wj docs` with no query documents every error code.** The HTML, Markdown and JSON pages came from a separate list of 5 codes; they now show
  every code `wj explain` knows, and `wj docs --format json` writes the same `errors.json` as `wj agent-index`: an object keyed by code,
  without the old `errors`, `categories` and `version` keys.
