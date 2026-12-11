# TODO 142. Replace TMR's WinUI brush workaround with Reactor control styling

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
2. Exercise the supported Reactor API on the actual window. Switch Ember → Dracula → TMR default with controls already on screen.
   Check the tab labels and underlines in both tab bars, generated radio and switch labels, slider range and thumb, and the dropdown's
   selected value and open list. Check restoration of the Windows accent, keyboard focus, disabled states and Windows high contrast.
3. Remove each direct brush override that Reactor replaces. Once the last one is gone, delete the WinUI brush projection,
   its update call in `window.rs` and the Cargo features used solely by that code. Preserve users' existing theme files and colour roles.
   The native title bar uses DWM independently in `placement.rs`. Replace its caption calls if Reactor also gains caption colour support.
