# TODO 141. Edit GUI colours and fonts in Settings

Target 0.1.4. Give users an **Appearance** page in **Menu → Settings** where they can try colour and font changes in the running window and keep their choices for the next launch.

## Existing settings

The GUI reads `settings\window.json` in TMR's home, with an account-specific filename for elevated runs. It already accepts up to 16 named colours for each of `colours.light` and `colours.dark`, in `#RRGGBB` or `#AARRGGBB` format. An omitted colour inherits its theme default. The theme selector is in General. Individual colours currently come from the file at startup. [Example with all colour keys](../../crates/tmr-gui/window.example.json)

## Work for 0.1.4

- Expose the existing light and dark palette overrides in Settings. Show which theme is being edited and apply edits to the running window so the user can judge the result.
- Add an installed monospaced font picker and size controls for the Log and report text. Include the timer and keep its larger display size independently adjustable. Show sample report columns, digits and symbols in the chosen face.
- Persist the choices alongside colours in the existing window settings. Older files inherit the built-in appearance. Handle an unavailable font with the default fallback and keep Windows text scaling effective.
- Let users restore the appearance defaults without resetting their recorder, integrations or run settings. Preserve hand-edited settings, unrelated keys and the per-account storage already used for elevated runs.

The CLI inherits its terminal profile's font. Windows Terminal uses Cascadia Mono by default, with Consolas as its fallback. [Windows Terminal font settings](https://learn.microsoft.com/windows/terminal/customize-settings/profile-appearance#font-face)
