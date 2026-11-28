# TODO 138. Broader language coverage

PrimeBuild-pc supplied the initial window translations in PR 1, commit `bc320fc`. TMR's
`src/language/*.ftl` catalogues serve both frontends. TMR follows the ordered Windows UI
languages by default. GUI Settings saves a fixed language for both frontends. `--language=`
sets a one-launch override. Existing numeric IDs are append-only.

### Adding a translation

1. Copy `en.ftl` to a new catalogue under `src/language/`. Translate complete messages and keep
   the identifiers and named variables. Fluent lets translators move variables and choose CLDR
   plural forms. `AdminQuestion` and `ReportedBits` exercise these with actual GUI text.
2. Append a row to `languages!` in `src/language.rs` with the code, English name, native name
   and BCP 47 locale including script where relevant. Add the row to the guide and update the CLI
   help golden. Both selectors, both frontends and Windows language matching take the same registry.
3. Run the language tests. They check every catalogue against English for missing/extra messages
   and variable names, validate static labels, and exercise regional and script matching.
   Review translations in the native window and console at minimum width.

Windows detection uses the current user's display-language list. Fluent messages can select
plural forms and control word order. Windows settings and the checked-in Fluent resources
are read locally. [Microsoft UI language API](https://learn.microsoft.com/en-us/windows/win32/api/winnls/nf-winnls-getuserpreferreduilanguages)
and [Fluent selectors](https://projectfluent.org/fluent/guide/selectors.html).

### Remaining work

1. Inventory remaining English copy in the window and CLI. Start with the full CLI reference,
   setup and confirmation prompts, run setup, and descriptions surrounding engine reports.
   Keep config syntax, diagnostic identifiers and the saved record stable for support.
2. Select the next languages from a dated, published ranking by total speakers. Document how
   regional variants and scripts are counted. Keep existing numeric IDs stable.
3. Generate draft translations offline during development and review technical terms, inputs
   and the meaning of each permission prompt. Ship catalogues in the binary. Translation
   requires no service call when TMR runs.
4. Exercise long labels, accelerators, right-to-left layouts, locale-specific number/date presentation
   and CJK text with real native UI. Keep config and result numbers invariant. Invite native speakers
   to review each batch and distinguish draft coverage from reviewed translations.
