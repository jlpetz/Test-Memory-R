# TODO 141. Edit GUI colours, fonts and spacing in Settings

Implemented for 0.1.4 in **Menu → Settings → Appearance**. The old window left 20 DIPs at each side, 14 at the top and 16 at the bottom. The new default leaves 8 DIPs on all four sides. These are Windows device-independent pixels and scale with display DPI.

| Layout setting | Default | Range | Applies to |
| --- | ---: | ---: | --- |
| Window margin | 8 | 0–32 | Space between the client edge and the entire app, including the title and bottom of the tab content |
| Section spacing | 8 | 0–24 | Gaps between panels and groups, including their main padding |
| Control spacing | 6 | 0–16 | Gaps between related controls, labels and rows |

General text and formatted tables share an installed font family and base size (14 DIPs). Headings and captions scale from it. The Log, plain-text reports and timer share a monospaced family. Log and report text default to 12 DIPs and the timer to 20. Windows DirectWrite enumerates installed fonts and identifies fixed-width families on a background thread when Appearance first opens. The interface falls back to Segoe UI Variable and Segoe UI. Monospaced text falls back to Cascadia Mono and Consolas.

Each theme has 18 colour roles. Windows light/dark selection stays under General. Appearance lets you edit either palette with a colour picker, opacity and hex input. The preview shows the selected palette, font groups and spacing. Window surfaces, cards, text, standard buttons, status indicators, table stripes, progress and chart colours share these roles. Windows owns the title bar, input text and fill, focus and disabled states. Native text fields and selectors keep their paired system brushes on a custom surface.

Closing Settings saves the edits in the existing per-home, per-account window settings. An existing file can still supply `colours.light` and `colours.dark`; missing entries inherit their defaults. A single colour can be restored to its inherited value. **Restore appearance defaults** restores the fonts, sizes, spacing and both palettes. The settings writer merges changed appearance fields with the current file under the settings lock. During a test it can save appearance independently of pending run preferences. [Example settings file](../../crates/tmr-gui/window.example.json)

The native WinUI fixture changes the window margin and measures the heading's position, then changes the timer size and measures the preview clock. It enters a hex colour, reads the rendered foreground and verifies that both the per-colour and appearance resets work. The recorder keeps its separate preference. Focused settings tests cover legacy files, missing and invalid values, concurrent edits and appearance-only saves during a test.
