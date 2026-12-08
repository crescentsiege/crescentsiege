# Manual platform tests (T-PLAT-01 to T-PLAT-03)

The M4 UI entry cases (UIS-034, UIS-061) are in [ime.md](ime.md).

These need a person at a real desktop. Run them on each release OS (Windows, Linux, macOS) and
record the results in the table at the end. The automated parts run in CI: the unit tests in
`crates/cs-platform/tests/` and the smoke test (`cs-client --smoke-test 120`).

## Setup

1. Build the client: `cargo build --release -p cs-client`. The binary is
   `target/release/cs-client` (`cs-client.exe` on Windows).
2. Start it from a terminal with the input log on, so you can read the events:
   `target/release/cs-client --input-log`
3. The test keys below are **physical** keys: they sit in the same place on every layout.
   On macOS laptops hold `Fn` with the F-keys (or turn on "Use F1, F2, etc. keys as standard
   function keys").

| Key | Action |
|---|---|
| F1 | windowed, 1280x720 |
| F2 | windowed, 1600x900 |
| F3 | borderless full screen on the current monitor |
| F4 | exclusive full screen, 1280x720 (closest mode) |
| F5 | exclusive full screen, 1920x1080 (closest mode) |
| F6 | text input (IME) on/off; background turns green while on |
| F7 | cursor: OS arrow, hidden, custom yellow crosshair (hot spot in the middle), then back |
| F8 | cursor grab: none, confined, locked, then back to none |
| F9 | clipboard: paste (printed) then copy "Crescent Siege clipboard test" |

Each mode change prints `[mode] requested ... -> ...` and any `[mode] warning:` lines (for
example exclusive full screen on Wayland, which falls back to borderless).

## T-PLAT-01: start, render, close (PLAT-002, PLAT-003)

On a fresh machine of each OS, logged in as a normal (non-administrator) user:

1. Copy only the release binary to a new folder and run it without arguments (no installer).
2. Expect a window titled "Crescent Siege" filled with a dark blue colour.
3. Close it with the window's close button. Expect it to close at once; in a terminal,
   `echo $?` (or `echo %ERRORLEVEL%` on Windows) prints `0`.
4. Check that nothing was written next to the binary.
5. Also run `cs-client --smoke-test 120`: it closes by itself and prints
   `smoke test passed: 120 frames rendered, window closed`, exit code 0.

## T-PLAT-02: modes, minimise, focus (PLAT-010, PLAT-012)

1. Press F1, then F2: the window resizes to each size without restarting; the log shows
   `Window(Resized { size: ... })` with the physical size.
2. Press F3: borderless full screen. Press F1 to go back.
3. Press F4, then F5: exclusive full screen at two resolutions (the monitor changes mode). Press
   F1 to go back. On Wayland expect a warning and borderless instead.
4. With two monitors, drag the window to the second monitor and repeat F3 and F4: full screen
   uses the monitor the window is on.
5. Minimise the window. The log shows `RenderingChanged { rendering: false }`. Watch GPU use for
   10 seconds (Windows: Task Manager > Performance > GPU; macOS: Activity Monitor > Window > GPU
   History; Linux: `nvidia-smi -l 1`, `intel_gpu_top` or `radeontop`): it must be near zero, and
   the process CPU use must stay low. Restore the window: `rendering: true`, the colour is back.
   (On Wayland the compositor gives no minimise signal; there, rendering is throttled by the
   compositor instead. Note what you see.)
6. Hold W, and while holding it alt-tab (Cmd-Tab on macOS) to another application. The log must
   show `Key(... physical: Code(KeyW) ... state: Released ...)` before
   `FocusChanged { focused: false }` (marked `synthetic: true` when the platform layer made it).
   Release W, alt-tab back: no further W events; W is not stuck.
7. Press F8 until the log shows grab `Confined`. The cursor cannot leave the window. Alt-tab
   away: the cursor is free. Come back: it is confined again. (macOS cannot confine; the log says
   the grab is not supported. Linux X11 cannot lock; `Locked` falls back to `Confined`.)
8. Repeat steps 1 to 6 once in each full-screen mode. No crash, no stuck key.

## T-PLAT-03: layouts and IME (PLAT-020, PLAT-021)

Keyboard layouts (add them in the OS settings and switch with the OS shortcut):

1. **German (QWERTZ).** Press the key in the US "Y" position. The log shows
   `physical: Code(KeyY)`, `logical: Character("z")` and `Text(Chars("z"))`. The F-keys and the
   key in the US "W" position (`KeyW`) still act the same.
2. **French (AZERTY).** Press the key in the US "A" position: `Code(KeyA)`, `Character("q")`,
   `Chars("q")`. Press the key in the US "1" position without Shift: `Code(Digit1)`, text `&`.
3. Type an accented character with a dead key (for example `^` then `e` on French): the text
   stream shows `Chars("ê")`; the key stream shows `Dead(...)` for the first key.

IMEs (Korean, Japanese and Chinese on each OS; Linux: fcitx5 or IBus):

1. Press F6 (background turns green). The log prints where the IME cursor area is (the window
   centre).
2. **Korean (2-set):** type `gksrmf`. The log shows `CompositionStart`, then
   `CompositionUpdate { text: ... }` for each step, and `CompositionCommit("한글")` (possibly in
   two commits, one per syllable).
3. **Japanese (romaji input):** type `nihongo`, press Space to convert, Enter to accept. Expect
   updates with the cursor range and a final `CompositionCommit("日本語")`. Start another word and
   press Escape until it clears: `CompositionCancel`.
4. **Chinese (pinyin):** type `zhongwen`, pick a candidate with Space or a digit:
   `CompositionCommit("中文")`.
5. For each IME, the candidate window must open next to the window centre (the IME cursor area),
   not in a screen corner.
6. Press F6 again: text input off; typing letters gives key events and `Chars`, no composition.

There is no on-screen text field yet (specs/26); the console log stands in for it.

## Other checks

- **Cursors (PLAT-023):** F7 cycles OS arrow, hidden, custom crosshair; the custom cursor's
  click point is its centre (click with it and compare the logged `position`).
- **Clipboard (PLAT-050):** copy some text in another app, press F9: `[clipboard] pasted "..."`.
  Then paste in another app: `Crescent Siege clipboard test`.
- **Headless (ARCH-002):** `cs-client --headless` exits 0 without opening a window.

## Results

| Test | Windows | Linux X11 | Linux Wayland | macOS |
|---|---|---|---|---|
| T-PLAT-01 | | | | |
| T-PLAT-02 | | | | |
| T-PLAT-03 layouts | | | | |
| T-PLAT-03 Korean IME | | | | |
| T-PLAT-03 Japanese IME | | | | |
| T-PLAT-03 Chinese IME | | | | |
| Cursors, clipboard | | | | |

Write the date, OS version, and any deviation in each cell.
