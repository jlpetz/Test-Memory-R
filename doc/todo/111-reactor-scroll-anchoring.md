# TODO 111: Reactor, the Log tab following its end, in a monospaced font

Two things the window's Log tab waits on Reactor for (the owner, 2026-10-31: for later; 2026-11-01: both).

## The scroll

The Log tab reads oldest at the top (TODO 109, 97c4bc9), so its newest line is at the bottom, and it should follow it as lines come,
unless the user has scrolled back to read. Reactor (windows-reactor 0.100.0, and its master on 2026-10-31) can't: ScrollViewer and
ScrollView expose only their scroll-bar visibility, with no offset, no scroll-to, no anchoring and no scroll events.

Another user asked for it on 2026-10-30: windows-rs issue 5272, "windows-reactor: expose programmatic scrolling (ScrollViewer
offset/shift, ListView::scroll_into_view, ElementRef::bring_into_view)", open, no replies on 2026-11-01. Its use case is a chat client
opening at the newest message. It proposes, in order: a `vertical_offset()` getter with a one-shot `scroll_to(f64)`; `ListView::
scroll_into_view(index)`; `ElementRef::bring_into_view()`, exposing the native `StartBringIntoView` Reactor already has behind its `test`
feature. Any one serves the Log tab: the first lets it follow the end only while the user is at it (read the offset, scroll if at the
bottom), the others follow it always.

So no issue of our own: our case can go on 5272 as a comment. It posts under the owner's GitHub account, so only on their word. A
draft:

> The same need for a log view that grows: it should follow its newest line while the user is at the end, and hold still once they've
> scrolled back to read (UWP's `KeepLastItemInView`). Proposal 1 covers both halves, since the offset getter tells us whether the user
> is at the end. We moved our lists off ListView over windows-rs issue 5222, so ScrollViewer is the one we'd use.

## The font

The Log tab shows the console's lines as text, and the console's tables line up by padding spaces, which needs a monospaced font. Reactor
0.100.0 has no font family on TextBlock; its master has one (2026-10-31). The report panel needs none: it draws each table as a grid, a
cell a value. The timer's font (TODO 7) comes with the same release.

## 0.1.4 migration (2026-12-04)

The owner wants the GUI migration to be a main feature of 0.1.4. Microsoft published `windows-reactor` 0.101.0 on November 30.
TMR 0.1.3 pins 0.100.0 for both the window and its tests. The new crate targets the installed Windows App Runtime 2.6.4.
Update both pins, check the runtime bootstrap and download prompt against a clean desktop, and align the guide, installer text and
winget runtime dependency with the verified requirement. [Microsoft release 101](https://github.com/microsoft/windows-rs/releases/tag/101)
and [0.101.0 runtime documentation](https://docs.rs/windows-reactor/0.101.0/windows_reactor/).

Port the existing window, dialogs and GUI test harness first. Exercise startup, demo, settings, the administrator and large-page
dialogs, and stop/close while a run is active. Then restore the grant dialog's tooltips, set the Log and timer fonts, and implement
follow-at-end. Upstream closed #5272 with `ScrollView` view observations, scroll requests and anchor ratios. Test that new lines
stay in view at the bottom and that scrolling back holds the reader's place. The slider, compact layout and copying several Log
lines remain tracked under TODO 135. [Upstream scrolling decision](https://github.com/microsoft/windows-rs/issues/5272).

## Port and native verification (2026-12-07)

Reactor 0.101 removed `test::Pump`. The GUI uses its typed collection keys, native `ContentDialog` attachments and menu callbacks.
The Log opens at the latest row, follows while the reader is at the bottom, and preserves the visible line as the oldest of its
1,000 displayed rows expire. The Log and timer use Consolas. Grant candidates have a tooltip with the full account name.

The Windows UI Automation tests use the Windows-provided client. One exercises the production window with a disposable home,
including Menu, Settings, About, tab changes and the simulated demo chart. A second supplies known data to production controls.
It verifies toggles, report text, grant selection and scroll position through both ordinary growth and capped rollover.
The tests passed on x64 Windows App Runtime 2.7.0.0. The setup script checks for x64 2.6.4 or later in the 2.x family.
On a clean desktop, verify the missing-runtime download prompt. The release checklist covers the winget catalog transition.
[Running the desktop tests](../dev_setup.md#testing-the-window) · [Microsoft's Reactor test suite](https://github.com/microsoft/windows-rs/blob/101/crates/tests/libs/reactor/readme.md).

In the grant dialog, WinUI exposes the account name on the text inside each selectable row. The row's own automation name was empty.
The desktop test selected the account through that row. Screen-reader narration still needs a hands-on check.

The Run setup memory slider has since shipped. The Log and expanded reports offer multiline selection. The Log, timer and report text
now prefer Cascadia Mono with Consolas as fallback. The narrower-window proposal is still open.
[Selection controls and tradeoffs](135-forum-feedback.md#selecting-log-lines-and-report-rows-item-5-2026-12-09) · [Runtime appearance settings for 0.1.4](141-gui-appearance-settings.md).

On 2026-12-11 the owner confirmed that the Log tab auto-scrolls as new lines arrive on a connected desktop.

### Scrollbars outside the output text (2026-12-23)

The Log and startup report tabs (including System, Memory and Threads) reserve fixed 16-DIP gutters on the right and bottom.
WinUI's native `ScrollView` template normally spans the text presenter across the scrollbar tracks. Padding the
last row of scrollable content only protects that row at the end of the output.

Reactor 0.101 exposes native scroll observations and requests. TMR uses these to link the selectable text viewport to the native
scrollbars behind its gutters. With the Windows auto-hide preference, each overflowing axis shows a steady position indicator.
Hovering or focusing the gutters reveals the native draggable controls. With Windows set to always show scrollbars, the native controls
remain visible. Appending output retains the Log's existing follow-at-end and reading-position behaviour.

In Run → Results the step list only scrolls vertically. Its header and striped rows leave the same 16-DIP space
at the right edge so the native thumb stays outside the row and its focus outline. Step reports and the Final summary
can scroll in both directions and use the same fixed gutters as the Log, in both table and text modes.

The upstream request asks for two independent choices on a single `ScrollView`: reserve space outside the text for each native
track, and let application-driven scrolls move the position indicator quietly. WinUI binds the presenter's margin to the control's
`Padding` and requests visible indicators when a loaded view changes. Reactor's `animate` argument controls the scroll motion.
[Upstream request #5645](https://github.com/microsoft/windows-rs/issues/5645) ·
[WinUI template](https://github.com/microsoft/microsoft-ui-xaml/blob/336907e2055bdfe9a68766b99d2bcc0a6f4f8a68/controls/dev/ScrollView/ScrollView.xaml#L155-L169) ·
[WinUI indicator handling](https://github.com/microsoft/microsoft-ui-xaml/blob/336907e2055bdfe9a68766b99d2bcc0a6f4f8a68/controls/dev/ScrollView/ScrollView.cpp#L1008-L1022)

At the next Reactor upgrade, try both on one view. Remove the paired views, range synchronization and drawn indicators in
`window/output_scroll.rs` once the last visible line and rightmost characters remain readable at every scroll position, including
after resize. With Windows auto-hide enabled, verify that appends follow the tail quietly and scrolling back holds the reader's
place through rollover. Check wheel and keyboard input over text, native dragging and track clicks in the gutters, keyboard focus
and UI Automation scrolling. Repeat with always-visible bars. Keep the desktop coverage for reports opening at the top, both axes
gaining and losing overflow, and the Log following at the bottom.

## Window placement (2026-12-12)

Reactor 0.101.0 now restores the window before showing it through `initial_placement` and reports subsequent moves, resizes and
maximisation through `on_window_placement`. TMR supplies a saved position only if at least half the window fits on one connected
display and the middle of its title bar is reachable. Windows chooses a fresh position when a monitor has disappeared.

Existing `window.json` files keep their client size in device-independent pixels. TMR also saves the restored frame's physical size
to identify the right monitor when a window straddles displays with different scale factors. The small native window procedure
still receives Windows theme changes and close requests while an owned file picker is open. Reactor supplies the window handle
for those operations and the native caption colours. [Upstream placement API](https://github.com/microsoft/windows-rs/pull/5040) · [Picker and caption follow-ups](142-reactor-control-theming.md)

One native read remains at close. A Windows UI Automation fixture opened an old settings file maximised, restored its 800 × 720
client, moved the window from (40, 40) to (64, 72), maximised it again and closed it as soon as Windows reported Maximized.
Saving only the last Reactor observation kept the restored position and size but saved `maximized: false`. Reactor queues the
placement callback and can discard it when the window closes. Reading `GetWindowPlacement` at close made the same
fixture preserve all three values. The focused geometry tests also cover a window straddling displays at different scales.
The current upstream revision has the same dispatch behaviour. Remove the close read once Reactor guarantees a final observation.
[Upstream report with reproduction and source](https://github.com/microsoft/windows-rs/issues/5569)

## Windows binding choice (2026-12-07)

All four workspace crates call Windows directly. The engine uses topology, memory allocation, LSA privileges, WHEA event handles,
file security and WinRT audio. Some typed handles cross engine modules, and `tmr::home::elevation` exposes the Windows `Result` in its
public signature. Keep the typed projection for these paths. `num_cpus` had just two callers, both topology fallbacks. Using the same
`GetSystemInfo` call directly preserves its processor-group behavior and removes that dependency.

For the default x64 executable, `cargo tree -p test-memory-r --target x86_64-pc-windows-msvc -e normal --prefix none` showed 23
distinct `windows*` package/version pairs before migration. Aligning Reactor and `windows` at 0.101 gives 17 by default. Keeping
`std` and disabling the unused COM-authoring macros gives 15. The target-independent lockfile still includes older Windows crates
through `chrono`'s optional time-zone dependencies for other targets.

The wasapi-rs proposal checks in generated bindings. Microsoft supports both generation and feature-gated use of `windows`. Release 101
publishes the umbrella crate and the focused crates on the same version line.
[wasapi-rs PR 74](https://github.com/HEnquist/wasapi-rs/pull/74) · [Maintainer guidance](https://github.com/microsoft/windows-rs/issues/5246#issuecomment-7288293992) · [Release 101](https://github.com/microsoft/windows-rs/releases/tag/101).

An isolated `windows-bindgen` 0.101.0 trial filtered `GetUserPreferredUILanguages`, `MUI_LANGUAGE_NAME` and `ERROR_INSUFFICIENT_BUFFER`.
Its `.sys()` output was 7 lines (375 bytes) and needed only `windows-link`. The `.full()` output was 22 lines (805 bytes) and used
`windows-core` and its three dependencies. Both compiled and read the current user's language list. This API is the engine's only use of
`Win32_Globalization`. Moving that call would remove one feature, while the four crates would still need `windows`. Revisit generation
for a self-contained group of calls if clean build time or executable size justifies maintaining the filter, generated output and raw
error conversions. The trial did not measure build time or executable size. [Microsoft's generator](https://github.com/microsoft/windows-rs/blob/101/crates/libs/bindgen/readme.md).
