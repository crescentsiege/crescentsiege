# T-SET-20 display settings checklist

Run on a real desktop with two monitors. Use a client build and a realm profile whose settings
window exposes window mode, resolution, monitor, refresh rate and Apply. Start with a fresh test
realm settings directory and a nonzero `display_confirm_time`. Keep the client log and record the
OS, window system, GPU, monitor models, desktop modes, available refresh rates and scaling.

- [ ] **Lists and placement.** Open settings in windowed mode. Confirm the primary monitor is
  listed first and the sorted, unique resolutions fit the selected monitor's usable work area
  with the current window size also available. Pick the second monitor and verify its resolution
  and refresh lists update before applying. Apply and keep the change. The decorated window moves
  to the selected monitor where the window system supports positioning. On Wayland also check
  compositor-controlled placement.
- [ ] **Fixed window size.** Check that dragging the window border leaves the client area at the
  chosen resolution. Apply a new resolution and check the client area updates. Test a compositor
  that gives the window a different size and check that the world and HUD fill the actual area
  with correct proportions. Check that the client logs the size difference once, stays windowed,
  and keeps the configured resolution after restart. Move the window and check that placement is
  remembered. Set a saved position outside the monitor and verify the window opens centred.
- [ ] **Borderless.** Select borderless on both monitors. Check that each client area covers the
  chosen desktop at its current mode. Return to windowed and check that the chosen windowed size
  is restored. Confirm and restart to check persistence.
- [ ] **Exclusive.** Where offered, try two resolutions and two refresh rates on each monitor.
  Check the active mode and rate in the monitor or OS display information. Confirm one change,
  decline one with No, decline one with Escape, and let one time out. Alt-tab on a timeout trial
  and verify that the countdown continues. Check the actual mode and saved values after each trial.
- [ ] **Wayland.** Run a native Wayland session. Check that exclusive is absent and a stored
  `fullscreen` choice starts in borderless. Check monitor choices and fullscreen entry/exit.
- [ ] **Hotplug.** With settings open, unplug the selected secondary monitor. Verify that the
  choice falls back to primary and the lists refresh. Reconnect it and choose it again. Repeat
  removal during an unconfirmed change and check that the client recovers to a visible mode.
- [ ] **DPI.** Use 150% desktop scaling with `ui.scale = auto`. Switch between monitors with
  different scales in windowed mode, then switch modes on the 150% monitor. Verify physical
  client size, UI layout, pointer hit testing and centred confirmation boxes.
- [ ] **Interrupted confirmation.** Apply a visible display change and terminate the process
  while the countdown is visible. Check that `display.pending` exists. Restart and verify
  that the previous display is restored, the recovery message appears, and the marker is removed.
- [ ] **Profile and flags.** Try a profile resolution filter that excludes the desktop mode and
  another that excludes every listed size. Use a stored or flagged size absent from the resulting
  list and verify snapping by nearest area. Check the warning when the filter is relaxed.

| Platform | Build and monitor setup | Result |
|---|---|---|
| Linux X11 | | Unverified |
| Linux Wayland | | Unverified |
| Windows | | Unverified |
| macOS | | Unverified |

On Linux, the client smoke walk uses Xvfb, xdotool and xprop to check the fixed size hints
and verify the surface, scene, camera and UI after a forced resize. The walk also samples the
screenshot at the right and bottom edges. Set `VK_DRIVER_FILES` to the lavapipe ICD manifest
on the test machine.

```sh
xvfb-run -a -s '-screen 0 1280x900x24 -extension GLX' \
  cargo test -p cs-client --features dev --test windowed_smoke \
  t_gst_01_windowed_release_with_options_and_select_scene -- --ignored
```
