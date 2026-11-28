# TODO 138. Broader language coverage

PrimeBuild-pc supplied the initial window translations in PR 1, commit `bc320fc`. TMR's
`src/language/` catalogues serve both frontends. GUI Settings stores a language code.
`--language=` also accepts the English or native name, or a stable, one-based ID.

1. Inventory remaining English copy in the window and CLI. Start with the full CLI reference,
   setup and confirmation prompts, run setup, and descriptions surrounding engine reports.
   Keep config syntax, diagnostic identifiers and the saved record stable for support.
2. Select the next languages from a dated, published ranking by total speakers. Document how
   regional variants and scripts are counted. Keep existing numeric IDs stable.
3. Generate draft translations offline during development and review technical terms, inputs
   and the meaning of each permission prompt. Ship catalogues in the binary. Translation
   requires no service call when TMR runs.
4. Check catalogue keys, placeholders, plural forms and accelerators at build/test time.
   Exercise long labels, right-to-left layouts and CJK text with real native UI. Invite native
   speakers to review each batch and distinguish draft coverage from reviewed translations.
