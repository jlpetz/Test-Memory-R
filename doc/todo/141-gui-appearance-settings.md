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

The original Skin picker offered Custom, TMR default and six ZenTimings-inspired skins. Mint takes its green accents from DarkMint, Ember its warm colours from BurntOrange, and Retro its violet and pink from RetroWave. ASUS ROG uses a near-black surface, red accents and silver text. Dracula combines slate, lavender and pink. Black pairs a black background with silver-blue accents. ASUS ROG is the only motherboard-branded theme in the upstream picker reviewed on December 11, 2026. [ZenTimings theme picker](https://github.com/irusanov/ZenTimings/blob/1bd72988d6d3164a3202a5d39144f1d665d04806/WPF/Windows/OptionsDialog.xaml) · [ASUS ROG](https://github.com/irusanov/ZenTimings/blob/1bd72988d6d3164a3202a5d39144f1d665d04806/WPF/Themes/AsusRog.xaml) · [Dracula](https://github.com/irusanov/ZenTimings/blob/1bd72988d6d3164a3202a5d39144f1d665d04806/WPF/Themes/Dracula.xaml) · [Black](https://github.com/irusanov/ZenTimings/blob/1bd72988d6d3164a3202a5d39144f1d665d04806/WPF/Themes/Black.xaml)

The TMR adaptations define all 18 roles for both light and dark mode, use distinct chart lines, keep error and verdict colours consistent, and use 6-DIP section and 4-DIP control spacing. They use TMR's existing font defaults.

The active skin ID lives separately from the saved Custom fields. Browsing built-ins preserves Custom across restarts. The first edit to a built-in copies its displayed values to Custom. Loading a file replaces Custom with the imported look. Both the native file picker and reading the JSON run off the GUI thread.

Portable themes are UTF-8 JSON with `theme_version` set to 1. Font and layout fields live in `appearance`, and colour overrides live in `colours.light` and `colours.dark`. The version identifies the file format independently of the TMR release. Additive fields in this format can be skipped. Missing values start from TMR defaults. An invalid known value, an unrecognised skin ID or an unsupported version rejects the whole import. The loader also recognises unversioned window settings files and reads only their appearance. If a file selects a built-in, its ID identifies the look to import. [Sharing instructions and example](../../dist/docs/guide.md#running-a-test)

The native desktop check switches between built-ins and Custom, edits a preset, verifies its preview colour, and uses the Windows file picker to cancel, reject malformed JSON and load a valid file. The storage tests reopen settings from disk and verify the selector and Custom fields after concurrent edits.

### Hardware and vehicle skins

The December 15, 2026 sampler supplied 17 PC, seven F1, five Moto and three Car palettes. Each collection has its own prefix in the Skin picker. The original ASUS ROG skin appears as **PC · ASUS ROG**. Its stored ID is `asus-rog`, so older window settings and shared files select the same palette.

Each sampler entry showed one mode. TMR supplies its partner for the user's light or dark preference. In the native progress bar, one percentage label crosses both the track and the fill. The colour pairs account for that overlap and use the shared pass and error colours across all four collections.

| Collection | Design references |
| --- | --- |
| PC utilities | Adrenalin's crimson and violet, Ryzen Master's copper gauges and MSI's racing red on carbon distinguish the three dark instrument panels. [AMD Performance Metrics](https://www.amd.com/en/resources/support-articles/faqs/DH3-038.html) · [Ryzen Master](https://www.amd.com/en/products/software/ryzen-master.html) · [MSI Dragon Center](https://www.youtube.com/watch?v=F5qFe74mDPw) |
| PC utilities | Kingston uses cobalt and periwinkle, Corsair picks out test traffic in yellow and NZXT CAM lends its violet to a white case-inspired surface. NVIDIA's yellow-green and Razer's acid green use different seal colours. [Kingston FURY CTRL](https://apps.microsoft.com/detail/9nfkc78brs8w) · [Corsair iCUE](https://www.youtube.com/watch?v=gAbbyB0HvN0) · [NZXT CAM](https://nzxt.com/en-intl/pages/cam) · [NVIDIA App](https://www.nvidia.com/en-us/software/nvidia-app/) · [Razer Synapse](https://www.razer.com/synapse-4) · [Intel XTU](https://www.intel.com/content/www/us/en/gaming/resources/overclocking-xtu-guide.html) |
| PC hardware | ASRock's Taichi, Steel Legend, Nova and Riptide take their colours from the boards' heatsinks, finishes and lighting. [X870E Taichi](https://www.asrockchina.com.cn/mb/photo/X870E%20Taichi%28L1%29.png) · [X870 Steel Legend](https://www.asrockchina.com.cn/mb/photo/X870%20Steel%20Legend%20WiFi%28L1%29.png) · [X870E Nova](https://www.asrockchina.com.cn/mb/photo/X870E%20Nova%20WiFi%28L1%29.png) · [B850 Riptide](https://www.asrockchina.com.cn/mb/photo/B850%20Riptide%20WiFi%28L1%29.png) |
| PC hardware | G.SKILL uses the Royal heat spreader and crystal light bar, Gigabyte the AORUS cooler, and Noctua the original cream fan frame and brown rotor. [Trident Z5 Royal](https://www.youtube.com/watch?v=Dra7HBg0O08) · [AORUS XTREME](https://www.youtube.com/watch?v=UX02QSzbtOA) · [Noctua NF-A12x25](https://www.youtube.com/watch?v=mOKrM4bX6GY) |
| F1 | The 2026 launch liveries supply Ferrari's white and scarlet, McLaren's papaya and anthracite, Aston Martin's green and lime, Mercedes' silver and turquoise, Alpine's blue and pink, Audi's titanium and lava red, and Cadillac's black and pearl. [Formula 1's 2026 liveries](https://www.formula1.com/en/latest/article/poll-vote-for-your-favourite-2026-f1-livery.3djb06tTuPzpKd1Jo4DG5w) |
| Moto | The five motorcycle palettes follow specific paint schemes, including Ducati's tricolour fairing and Suzuki's yellow plastics and blue saddle. [Ducati Panigale V4 Tricolore](https://www.ducati.com/ww/en/bikes/panigale/panigale-v4-tricolore) · [Kawasaki Ninja ZX-10R](https://www.kawasaki.com/en-us/motorcycle/ninja/supersport/ninja-zx-10r) · [Yamaha YZF-R1](https://www.yamahamotorsports.com/models/yzf-r1) · [Suzuki RM-Z450](https://suzukicycles.com/motocross/2026/rm-z450) · [KTM 990 RC R](https://www.ktm.com/en-au/models/supersport/2026-ktm-990-rc-r.html) |
| Car | Ford's road-going Gulf GT uses powder blue and orange. The Pearl Pink 911 and Artisan Red MX-5 pair exterior paint with their trim colours. [Ford GT Heritage Edition](https://www.gulfoilltd.com/news/2019-ford-gt-heritage-edition-brings-gulf-oil-livery-to-the-street) · [Porsche 911 Pearl Pink](https://newsroom.porsche.com/en/2022/history/porsche-klassik-911-pearl-pink-metallic-arno-haslinger-mark-philipp-porsche-grossglockner-high-alpine-road-29238.html) · [Mazda MX-5 35th Anniversary](https://www.mazda.com.au/mazda-news/mazda-celebrates-mx-5-35th-anniversary/) |

## Window pages and confirmations

Settings, About and Word bits share the main window's themed frame. About gives the selectable build and runtime details the full width. Word bits uses the available height for up to 64 live rows and keeps its column headings visible. Close and Escape return to the dashboard and restore keyboard focus to the control that opened the page. A run can still present a confirmation while a page is open.

Large-page setup pauses the run for a decision. Its native dialog shows the account or group choices in a scrolling list and requires an explicit selection to grant the right. A broad group requires a second confirmation. Elevated-run consent, calibration Keep/Replace and restoring defaults also retain native modal focus and their existing cancellation behaviour. The Sanitize completion dialog shows the output paths and replacement summary with one Close button. File pickers and the errors shown before the GUI can start use Windows dialogs.
