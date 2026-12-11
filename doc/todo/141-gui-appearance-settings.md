# TODO 141. Edit GUI colours, fonts and spacing in Settings

Implemented for 0.1.4 in **Menu → Settings → Appearance**. The old window left 20 DIPs at each side, 14 at the top and 16 at the bottom. The new default leaves 8 DIPs on all four sides. These are Windows device-independent pixels and scale with display DPI.

| Layout setting | Default | Range | Applies to |
| --- | ---: | ---: | --- |
| Window margin | 8 | 0–32 | Space between the client edge and the entire app, including the title and bottom of the tab content |
| Section spacing | 8 | 0–24 | Gaps between panels and groups, including their main padding |
| Control spacing | 6 | 0–16 | Gaps between related controls, labels and rows |

All four Settings tabs share a panel that follows the main window as it resizes. Its heading, tabs and Close button stay visible as the selected page scrolls. The native layout fixture opens Appearance at the default 860 × 960 DIPs, resizes to the 720 × 680 minimum with Settings open and reaches the last control with Fonts and Colours expanded.

General text and formatted tables share an installed font family and base size (14 DIPs). Headings and captions scale from it. The Log, plain-text reports and timer share a monospaced family. Log and report text default to 12 DIPs and the timer to 20. Windows DirectWrite enumerates installed fonts and identifies fixed-width families on a background thread when Appearance first opens. The interface falls back to Segoe UI Variable and Segoe UI. Monospaced text falls back to Cascadia Mono and Consolas.

Each theme has 18 colour roles. Windows light/dark selection stays under General. Appearance lets you edit either palette with a colour picker, opacity and hex input. The preview shows the selected palette, font groups and spacing. Window surfaces, cards, text, status indicators, table stripes, progress and chart colours share these roles.

The native title bar takes the window background and primary text colours. Both tab bars use the surrounding surface. The accent colours the selected tab underline, slider thumb and range, selected radio, active toggle and dropdown selection. Control backgrounds also apply to buttons and inputs. Choosing TMR default restores the WinUI brushes and the Windows caption. Windows supplies the caption buttons, keyboard focus cues and disabled states. WinUI still chooses the text colour for native tab names, radio and toggle labels, and dropdown list items.

TODO 142 tracks replacing the direct WinUI brush calls when Reactor exposes those controls. [Upstream request and migration checks](142-reactor-control-theming.md)

Closing Settings saves the edits in the existing per-home, per-account window settings. An existing file can still supply `colours.light` and `colours.dark`; missing entries inherit their defaults. A single colour can be restored to its inherited value. **Restore appearance defaults** restores the fonts, sizes, spacing and both palettes. The settings writer merges changed appearance fields with the current file under the settings lock. During a test it can save appearance independently of pending run preferences. [Example settings file](../../crates/tmr-gui/window.example.json)

The native WinUI fixture changes the window margin and measures the heading's position, then changes the timer size and measures the preview clock. It enters a hex colour, reads the rendered foreground and verifies that both the per-colour and appearance resets work. The recorder keeps its separate preference. Focused settings tests cover legacy files, missing and invalid values, concurrent edits and appearance-only saves during a test.

## Built-in skins and shared themes

The Skin picker offers Custom, TMR default and six ZenTimings-inspired skins. Mint takes its green accents from DarkMint, Ember its warm colours from BurntOrange, and Retro its violet and pink from RetroWave. ASUS ROG uses a near-black surface, red accents and silver text. Dracula combines slate, lavender and pink. Black pairs a black background with silver-blue accents. ASUS ROG is the only motherboard-branded theme in the upstream picker reviewed on December 11, 2026. [ZenTimings theme picker](https://github.com/irusanov/ZenTimings/blob/1bd72988d6d3164a3202a5d39144f1d665d04806/WPF/Windows/OptionsDialog.xaml) · [ASUS ROG](https://github.com/irusanov/ZenTimings/blob/1bd72988d6d3164a3202a5d39144f1d665d04806/WPF/Themes/AsusRog.xaml) · [Dracula](https://github.com/irusanov/ZenTimings/blob/1bd72988d6d3164a3202a5d39144f1d665d04806/WPF/Themes/Dracula.xaml) · [Black](https://github.com/irusanov/ZenTimings/blob/1bd72988d6d3164a3202a5d39144f1d665d04806/WPF/Themes/Black.xaml)

The TMR adaptations define all 18 roles for both light and dark mode, use distinct chart lines, keep error and verdict colours consistent, and use 6-DIP section and 4-DIP control spacing. They use TMR's existing font defaults.

The active skin ID lives separately from the saved Custom fields. Browsing built-ins preserves Custom across restarts. The first edit to a built-in copies its displayed values to Custom. Loading a file replaces Custom with the imported look. Both the native file picker and reading the JSON run off the GUI thread.

Portable themes are UTF-8 JSON with `theme_version` set to 1. Font and layout fields live in `appearance`, and colour overrides live in `colours.light` and `colours.dark`. The version identifies the file format independently of the TMR release. Additive fields in this format can be skipped. Missing values start from TMR defaults. An invalid known value, an unrecognised skin ID or an unsupported version rejects the whole import. The loader also recognises unversioned window settings files and reads only their appearance. If a file selects a built-in, its ID identifies the look to import. [Sharing instructions and example](../../dist/docs/guide.md#running-a-test)

The native desktop check switches between built-ins and Custom, edits a preset, verifies its preview colour, and uses the Windows file picker to cancel, reject malformed JSON and load a valid file. The storage tests reopen settings from disk and verify the selector and Custom fields after concurrent edits.

## Window pages and confirmations

Settings, About and Word bits share the main window's themed frame. About gives the selectable build and runtime details the full width. Word bits uses the available height for up to 64 live rows and keeps its column headings visible. Close and Escape return to the dashboard and restore keyboard focus to the control that opened the page. A run can still present a confirmation while a page is open.

Large-page setup pauses the run for a decision. Its native dialog shows the account or group choices in a scrolling list and requires an explicit selection to grant the right. A broad group requires a second confirmation. Elevated-run consent, calibration Keep/Replace and restoring defaults also retain native modal focus and their existing cancellation behaviour. The Sanitize completion dialog shows the output paths and replacement summary with one Close button. File pickers and the errors shown before the GUI can start use Windows dialogs.
