# First boot on real hardware: checklist (hardening plan, stages 4 and 5)

Status: **prepared, not yet run.** Everything published so far was measured in a KVM/VFIO guest with a virtual
display. A person at the machine is needed for this stage; plan about two hours.

What is tested and what is not, as of 2026-12-23:

| Piece | State |
|---|---|
| Boot guard logic (`tools/bootguard/bootguard.ps1`) | the same logic has rolled back or passed every trial build in the VM since build 2520; this repo version was dry-run in the VM (arm, trial boot, rollback plan with both fallbacks) |
| Real rollback to stock with the repo version | **not yet run** (planned on a disposable VM snapshot) |
| `tools/switch_driver.ps1` | parses; **not yet run** against a real driver switch |
| `tools/trial_logger.ps1` | run in the VM: telemetry lines, start and temperature events, bugchecks and unclean shutdowns picked up after a restart of the logger, frame-file summary on a synthetic file; PresentMon capture itself **not yet run** |
| Monitor output through the GPU's own connectors | **never exercised** on nvdriver: this checklist is the first time |

## 0. Before you start

- [ ] A second way into the machine if the screen stays black: SSH or Remote Desktop enabled and tested from
      another device, **or** a second display adapter (integrated graphics) with a monitor attached.
- [ ] Windows recovery reachable: know how your board enters the boot menu; have a Windows installation USB stick
      at hand for "Repair your computer".
- [ ] BitLocker: have the recovery key, or suspend protection for the session. Enabling test signing changes the
      boot configuration and BitLocker asks for the key afterwards.
- [ ] Secure Boot off and test signing on (`bcdedit /set testsigning on`, restart). Games with kernel anti-cheat
      will refuse to start in this mode; that is a limit of test signing, not something the driver can fix.
- [ ] Stock NVIDIA driver 621.47 installed and working first. Its package stays in the driver store and is the
      fallback. Check: `pnputil /enum-drivers | findstr /i nv_dispi`.
- [ ] Note the stock numbers you will compare against: idle power and temperature, fan behaviour, one benchmark.
- [ ] Restore point or disk image of the system drive.

## 1. Arm the guard, install, first boot

```powershell
# elevated PowerShell, in the repository's tools directory
.\bootguard\bootguard.ps1 -Register
.\switch_driver.ps1 -To Nvdriver -PackageDir <package dir> -Guard -Restart
```

- [ ] The machine restarts. **If the screen is black for more than three minutes: press reset once.** The second
      boot removes nvdriver and brings stock back by itself, then restarts a third time. Do not press reset again
      during that; give it five minutes. If the trial driver cannot be removed, the guard tries again on the next
      two boots, then stops and writes the reason to `%ProgramData%\nvdriver\bootguard\bootguard.log`.
- [ ] If Windows comes up: check Device Manager shows "NVIDIA GeForce RTX 5090 (nvdriver-windows)" without a
      warning sign, then confirm: `.\bootguard\bootguard.ps1 -Confirm`. Until you confirm, the next restart rolls back.
- [ ] If Windows bugchecks during boot, twice: it shows the recovery menu. Troubleshoot, Advanced options,
      Startup Settings, Restart, key 4 (Safe Mode). Safe Mode does not load the display driver. Then, elevated:
      `.\install_driver.ps1 -Uninstall`, restart.

Back to stock at any time: `.\switch_driver.ps1 -To Stock -Restart`.

## 2. Display (never tested on nvdriver before)

- [ ] Native resolution and refresh rate on the main monitor; text is sharp; no flicker.
- [ ] Each connector you use (DisplayPort, HDMI), one at a time.
- [ ] Second monitor: extend, duplicate, different refresh rates; move a window across.
- [ ] Hot-plug: unplug and replug each monitor; turn a monitor off and on.
- [ ] HDR on and off in Windows settings; an HDR video or game.
- [ ] Variable refresh rate (G-SYNC / FreeSync) in a game; the monitor's on-screen display shows a changing rate.
- [ ] Audio over HDMI / DisplayPort.
- [ ] Sleep and wake, twice; monitor power-save and wake; fast user switching; lock and unlock.
- [ ] Change resolution; rotate; full screen exclusive and borderless in one game; alt-tab ten times.

Write down each failure with what was on screen. One issue per failure.

## 3. Thermal, power, fans (no hypervisor in between)

- [ ] Idle for ten minutes: temperature, power (`nvidia-smi`), fan speed, compared with your stock numbers.
      Known gap: nvdriver has no idle clock or link power management yet (about 12 W against 3.7 W in the VM).
- [ ] Ten minutes of a GPU-bound benchmark: temperature curve, fans audibly ramp, power. Stop if the GPU reaches
      83 °C and has not levelled off; stock on this card levelled near 60 °C in the VM.
- [ ] After the load: fans come down, temperature returns to idle.

## 4. Trial weeks

```powershell
.\trial_logger.ps1 -Register        # records temperature, power, crashes, resets, driver changes
.\trial_logger.ps1 -Summary         # counts per day
```

- [ ] Use the machine as usual. After anything odd, note the time; the logger's `events.log` has the rest.
- [ ] The exit gate asks for two consecutive weeks with zero bugchecks and zero unrecovered hangs.
- [ ] Send back: `%ProgramData%\nvdriver\trial\events.log`, the summary, and any dump files it lists. Telemetry
      and frame-time files stay local unless you choose to share them; they contain the names of the programs
      that were in the foreground.

## 5. Games that refuse to start

List every game that refuses test-signing mode or an unknown display driver (kernel anti-cheat). This list
decides which games are possible at all before the driver is signed, and it goes into the README's known limits.
