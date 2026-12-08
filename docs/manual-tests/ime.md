# Manual IME tests for M4 (T-PLAT-03, T-UIS-04; UIS-034, UIS-061, PLAT-021)

These need a person at a real desktop with real input methods. Record results in the
table at the end. They extend the platform-level T-PLAT-03 checklist in [platform.md](platform.md), which uses
the client's F6 test key, to the M4 UI entries.

The automated parts run without a person:

- **T-UIS-04** runs scripted Hangul and Japanese compositions and checks password paste, select-all,
  copy and cut through `cs-ui` with
  `cargo test -p cs-testdata t_uis_04`.
- **Linux X11** runs fcitx5 with Hangul, Mozc and Pinyin under Xvfb and lavapipe. Install those input methods,
  Xvfb, xdotool, xprop, dbus-run-session, fontconfig and a CJK font. Run this command.

  ```sh
  CS_IME_TEST=1 cargo test -p cs-client --features dev --test ime_x11 -- --ignored --nocapture
  ```

  The harness starts a private D-Bus session and enables fcitx5's XIM on-the-spot style so winit receives
  preedit callbacks. It checks all three commits, caret-area movement and the password and digits focus modes.
  Set `CS_IME_VULKAN_ICD` if the lavapipe ICD is installed outside the system ICD directory.

The cases below cover what those can't: Wayland, Windows and macOS input methods, and the system's candidate
and composition windows.

## Setup

1. Build the developer client with `cargo build --release -p cs-client --features dev`.
2. Run `target/release/cs-client --dev --ui-test` (`cs-client.exe` on Windows). The five entries are Single
   line, Multi-line, Password, Digits only and 6 UTF-8 bytes. The test window looks for desktop CJK fonts.
   Set `CS_UI_TEST_FONT` to a CJK-capable TTF, OTF or TTC file to select one explicitly.
3. Add `--report ime.json` for a live record of focus, the caret rectangle, IME event counts and committed test text.
   The report omits password text. F6 toggles the inline preference and F10 closes the test window.
4. Also run the legacy-profile front end's login screen and character-create name entry using a legacy-profile package
   (`--content` or a release).
5. Input methods per OS:
   - **Linux:** Wayland (your compositor with fcitx5 over text-input-v3) and X11 (fcitx5 or IBus).
   - **Windows:** Microsoft Korean, Microsoft Japanese and Microsoft Pinyin.
   - **macOS:** Korean 2-Set, Japanese Romaji and Pinyin.

## Cases

For each OS and each input method (Korean, Japanese, Chinese), in the UI test screen's normal entry:

1. **Focus turns IME on (UIS-061, PLAT-021).** Click the entry. The input method can be switched on, and
   composing starts in the entry.
2. **Inline composition (UIS-061).** Type a syllable or word without committing: Korean `gksrmf`, Japanese
   `nihongo`, Chinese `zhongwen`.
   - With `ui.ime_inline = true`, the composition is drawn inline at the caret, underlined, in the entry's font,
     with the input method's cursor shown as the caret.
   - Where the platform layer receives composition text itself (Wayland, and today the platform layer on every
     OS), it is drawn inline even with `ui.ime_inline = false`. Only where the OS shows its own composition window
     does `ui.ime_inline = false` leave composition to that window, placed at the caret.
3. **Candidate window (PLAT-021).** The candidate window opens next to the caret, not at the window centre or
   a screen corner. Move the caret (type, use Home/End) and compose again; the window follows.
4. **Commit.** Commit with Space or Enter as the input method requires. The committed text replaces the
   composition: 한글, 日本語, 中文.
5. **Cancel.** Start a composition and press Escape. The composition disappears and nothing is committed.
6. **Focus change during composition.** Start a composition and click another entry or the blank window
   background. The original composition disappears. No stray characters appear in another entry.
7. **Byte limit (UIS-034).** In an entry with a small `max_bytes`, for example 6, compose and commit Korean
   text longer than the limit. The composition in progress does not count. On commit, text is inserted up to the
   last whole grapheme cluster that fits (two Hangul syllables at 6 bytes), and the rest is dropped.
8. **Password entry (UIS-034, UIS-061).** Focus the password entry. The input method is off: no composition
   is shown or committed, and typed characters still display one `*` each. The client declares password purpose
   through winit. Paste (Ctrl+V) and select-all work; copy and cut never do (UIS-034, Q-965). Check paste
   under native Wayland and under Xwayland as well as X11: a native Wayland session uses the compositor's
   data-control clipboard (wlroots-based and similar compositors). Where neither it nor Xwayland is
   available, the client log has one `clipboard unavailable` warning and paste does nothing.
9. **Digits entry.** Focus the digits entry. The input method is off, and only 0–9 are accepted.
10. **Legacy-profile front end.** On the login screen, the account entry composes as above, and the password entry
    behaves as case 8. Check the two limits against `front.login.account_max_bytes` and
    `front.login.password_max_bytes`. In the character-create name entry under the legacy profile, committing Hangul posts the
    `create.name_charset` message, because that profile's name rule is ASCII-only.

In the Multi-line entry, Enter adds a line break and Tab inserts nothing. In the Single line entry, Enter submits
the field. Type past its right edge and move the caret with Home and End to check horizontal scrolling. Switch
between Latin text and a multi-byte input method during selection, copy and paste.

Also run T-PLAT-03 from [platform.md](platform.md) in the same session: keyboard layouts by physical position,
and the raw IME rows with F6.

## Results

| Case | Linux Wayland | Linux X11 | Windows | macOS |
|---|---|---|---|---|
| 1 focus turns IME on | | | | |
| 2 inline composition | | | | |
| 3 candidate window at the caret | | | | |
| 4 commit (Korean, Japanese, Chinese) | | | | |
| 5 cancel | | | | |
| 6 focus change | | | | |
| 7 byte limit | | | | |
| 8 password entry | | | | |
| 9 digits entry | | | | |
| 10 legacy-profile front end | | | | |

Windows and macOS stay "unverified, needs a person" until someone records results here. The hosted CI
workflows are disabled, so their builds are not exercised in CI either.
