# TODO 142. Reactor follow-ups for the TMR window

| Integration | Status and next step |
| --- | --- |
| Control skins | Waiting on Reactor. Replace each native brush override once the equivalent Reactor API can apply a skin to mounted controls and restore Windows colours. The follow-up also covers TMR's account list, menu flyouts and two possible future controls. [#5567 and additional controls](https://github.com/microsoft/windows-rs/issues/5567#issuecomment-7622634096) |
| Native title-bar colours | Supplied the requested pre-show DWM example. A hidden WinUI window accepted both caption background and text colours, and their reset to the system default. On a release with the pre-show callback, check the first visible frame. The callback would let TMR apply its existing DWM colours earlier. [Feedback on #5401](https://github.com/microsoft/windows-rs/issues/5401#issuecomment-7623069882) |
| Embedded window icon | Waiting on support for caller-provided `HICON` in the window-appearance tracker. When it ships, check its ownership rules and replace the extracted `tmr-icon.ico` path. The maintainer consolidated #4973 into #5402 for windows and #5404 for tray icons. TMR needs the window API. [#5402](https://github.com/microsoft/windows-rs/issues/5402#issuecomment-6928341670) |
| Final placement at close | Normal placement uses Reactor. Closing immediately after maximising can discard the last observation. TMR reads the final placement once during close. Remove that read when Reactor passes the desktop regression. [#5569](https://github.com/microsoft/windows-rs/issues/5569) · [TMR regression](111-reactor-scroll-anchoring.md#window-placement-2026-12-12) |
| File pickers | Migrated the GUI's Open dialogs to Microsoft's `windows-pickers` 0.101.0. Reactor supplies the owner and receives the result. A separate STA keeps progress visible while the picker is open. Revisit the Reactor request helper if it gains equivalent behaviour. [Microsoft picker API](https://github.com/microsoft/windows-rs/blob/101/crates/libs/pickers/readme.md) |
| Tab selection | Requested a stable selected-item key. When available, use it in the main and Settings tab bars and remove reverse lookup by translated caption. Check duplicate labels, renaming, reordering and clearing selection. [#5568](https://github.com/microsoft/windows-rs/issues/5568) |
| Recorder Ctrl+wheel | Reactor 0.101 reports pointer positions but has no routed wheel delta. The recorder subscribes to WinAppSDK's `InputPointerSource.PointerWheelChanged` on its window's content island. A background MTA reads the displayed plot and viewport bounds through UI Automation when a Ctrl+wheel gesture arrives. Replace both bridges with a plot-local wheel callback when available. The desktop fixture checks the detail and overview plots, ordinary scrolling and wheel input outside the plots. |

## Word bits report intermittently stays behind the dashboard (2026-12-23)

Run `desktop_settings_layout` on the dedicated desktop. The fixture opens Settings and About, checks the dashboard at minimum size,
maximizes it, waits for a visible **Word bits** button, then invokes it. On commit `beb847e`, a client screenshot taken 10 seconds into
the failing fixture still shows the dashboard. Keyboard focus has reached the report's **Close** button, but UI Automation gives the
report, heading and button empty bounds. Another run of the same native executable shows the full report. Commit `b17a7c8` also had
the same timeout. Hosted CI reproduced the empty bounds in a 1024 by 697 client. [Run 51245948762](https://github.com/jlpetz/Test-Memory-R/actions/runs/51245948762)

The panel now occupies a full-size Grid cell of its own. Its layout is independent of the inline SplitView's remaining content width.
The dashboard keeps its keyed native pane for scroll position, report selection and keyboard navigation. While a panel is open, the
pane closes and its host takes zero width. The desktop fixture checks that **Close** has keyboard focus and the dashboard button is hidden.

The centered report must occupy at least 80% of the client width and 75% of its height, with
the heading and enabled **Close** visible inside the client. Closing must return focus to **Word bits**. The development workspace
keeps the passing and failing client screenshots, fixture logs and receipts in `baselines/2026-12-23-word-bits-panel/{pass,fail}/`.

## File picker comparison

An isolated Reactor window on x64 Windows App Runtime 2.7.2.0 updated its title every 150 ms. With either `request` or
`request_multiple`, the title stayed on tick 7 during 1.1 seconds with the modal picker open. With `show_for_hwnd` on a separate
single-threaded apartment (STA), the title advanced seven or eight ticks in the same interval. Both paths used the correct owner,
disabled it during selection, and returned the selected single or multiple files. Cancel returned `None` or an empty list.
The worker test also closed the owner with the picker open by cancelling the dialog first and then closing its owner.
[Reactor helper implementation](https://github.com/microsoft/windows-rs/blob/101/crates/libs/pickers/src/reactor.rs)

Windows UI Automation also exercised TMR's Appearance picker with a disposable settings directory. It verified the real owner
and modality, cancellation, loading a valid theme, reporting a malformed theme, and closing TMR with the picker's missing-file
prompt open. Theme-file reads run in the background after the picker releases its owner.

After the move to Reactor window handles, rendering the fixture's native title bar gave `#25171E` for dark Ember, `#282A36`
for dark Dracula and `#202020` after returning to the system default on the test desktop.

## Control styling

TMR 0.1.4 development uses `windows-reactor` 0.101.0. The Appearance picker changes skins while the window is open.
TMR calls WinUI directly from `crates/tmr-gui/src/window/native_theme.rs` to recolour brushes used by tab underlines, sliders,
switches, radios, buttons, inputs and dropdowns. The native tab names, generated radio and switch labels and dropdown items
still take the Windows light or dark foreground. TMR can already set the foreground on its own Reactor text blocks, including
button captions and slider headings. Reactor also accepts explicit on/off content for a switch. [Appearance behaviour](141-gui-appearance-settings.md)

On December 12, 2026, the published crate matched `ac9f713`. Six subsequent commits touched the Reactor library through
`b60c454`. Its public API still offered local resource overrides on Button and Expander only. In the native SelectorBarItem
template the normal label inherits Foreground, while the selected label has its own brush. Both states matter when testing a fix.
[Reactor comparison](https://github.com/microsoft/windows-rs/compare/ac9f713f12ba61f08ad93636c7b5d602988b8320...b60c45444c6c35b7bf625aaf6d7fa36469906014) · [WinUI tab template](https://github.com/microsoft/microsoft-ui-xaml/blob/0f90b61a0d0fb40f2ec60c4a4d12abe3f7c0fd01/controls/dev/SelectorBar/SelectorBar.xaml#L99-L106)

The upstream request includes a proposed Rust call and a native C# example. On x64 Windows App Runtime 2.7.2.0, changing the
existing brush changed the realised Run tab's text from peach to lavender with Run still selected. The adjacent Log tab stayed
white. Removing the selected-state resource alone left Run lavender while its normal foreground override was still present.
[Reactor issue #5567](https://github.com/microsoft/windows-rs/issues/5567)

## At the next Reactor release

1. Check the release's public API and upstream issue. If the release covers only some controls or states, migrate those and record the remaining gaps here.
2. Exercise the supported Reactor API on the actual window. Switch Ember → Dracula → TMR default (spaced) with controls already on screen.
   Check the tab labels and underlines in both tab bars, generated radio and switch labels, slider range and thumb, and the dropdown's
   selected value and open list. Check restoration of the Windows accent, keyboard focus, disabled states and Windows high contrast.
3. Remove each direct brush override that Reactor replaces. Once the last one is gone, delete the WinUI brush projection,
   its update call in `window.rs` and the Cargo features used solely by that code. Preserve users' existing theme files and colour roles.
   The native title bar uses DWM independently in `placement.rs`. Replace its caption calls if Reactor also gains caption colour support.
