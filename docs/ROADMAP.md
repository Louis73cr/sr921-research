# Roadmap & Implementation — persistent add-on (cloud-safe)

Design goal: add our features **without touching the stock rootfs slot (`p7`)**, so we can
always roll back to factory firmware, and keep the Vaillant cloud + app working alongside
Home Assistant. Constraint set by the owner: **never lose the Vaillant cloud; default
state must be restorable.**

## Proven: custom kernel+initramfs boots, SSH works (RAM-only)

Milestone reached with **zero eMMC writes**: U-Boot loads the stock FIT kernel, a
RAM-patched DTB (re-enabling the debug UART), and our cross-built initramfs over TFTP,
then boots it. A static ARMv7 dropbear starts and accepts key auth. Confirms HAB is open,
FIT needs no signature, and our toolchain targets the right ABI. See
`firmware/build_initramfs.sh` + `tools/ram_ssh_test*`.

Lessons: busybox/dropbear must be **ARMv7** (not the amd64 build host); this busybox has
`ifconfig` but no `ip`; `/init` parses the IP from the kernel cmdline in pure shell.

## Implemented persistence: modified rootfs on inactive slot `p6`

Recon finding: **the Vaillant kernel has no overlayfs** (not built-in, no `overlay.ko`),
while `mount --bind` works. Rather than injecting an `init=` wrapper via U-Boot `optargs`,
we opted for building a modified squashfs for the **inactive A/B slot (`p6`)** while
keeping the stock slot (`p7`) completely untouched for instant rollback
(`fw_setenv mender_boot_part 7` + `mender_boot_part_hex 7`).

See `firmware/build_rootfs_p6.sh` and `firmware/build_dropbear_musl.sh`. Key bring-up lessons:

1. **Static musl dropbear**: a glibc-static dropbear authenticates but fails `exec` after
   login with a signal; building against `arm-linux-musleabihf` (`STATIC=1`, pubkey-only)
   solves it.
2. **`/etc/nsswitch.conf`**: static dropbear cannot `dlopen` NSS modules (`compat`/`systemd`),
   so `files` must come first for `getpwnam(root)`.
3. **Neutralize OTA without breaking target isolation**: masking `mender-client.service`
   to `/dev/null` breaks `vg-vr920*.target` (which `Requires` it). Instead, a systemd
   drop-in replaces `ExecStart` with an inert `sleep` loop on `p6` only.
4. **Systemd ordering**: add-on units use `After=basic.target` (depending on `vg-*` targets
   causes an ordering cycle because those targets require `multi-user.target`).
5. **`/var` hooks**: everything that evolves (`sr921-bridge`, `blockapp` env, `boot.sh`)
   lives on writable `/var` (`p8`) and is updated over SSH without reflashing `p6`.

> Residual risk, documented honestly: the physical **parallel eBUS adapter** on the green
> 2-pin terminal remains the truly vendor-independent fallback if a future stock update on
> `p7` ever changed things.

## Implemented features

1. **SSH (dropbear, pubkey-only)** (`sr921-sshd.service`) — maintenance over LAN.
2. **OTA blocked on `p6` only** (`mender-client.service.d/override.conf`), `p7` untouched.
3. **Direct eBUS → Home Assistant bridge** (`bridge/`):
   - Standalone static-musl Rust binary (zero external crate dependencies) running on the
     gateway, eliminating the need for an external eBUS adapter or `ebusd` add-on.
   - Passive `busctl monitor` sniff + native minimal D-Bus client (`bridge/src/dbus.rs`)
     registered on `de.vaillant.ebus_router` (`subscribe(241)`).
   - Active polling of `0x08` HMU (`b509` RunData temperatures/pressure/speeds, `b51a`
     COP/power/compressor hours & starts, `b516` lifetime environmental & electric energy),
     `0x76` indoor unit backup heater energy (`b516`), and `0x15` VRC720 (`b524` registers +
     `b555` DHW schedule).
   - MQTT Discovery + writable controls: Zone 2 heat mode (`off`/`auto`/`day`/`night`),
     DHW setpoint & `b555` weekly schedule, HC1 heating curve / min-max flow / summer limit,
     bivalence points, room temp modulation, anti-legionella day/hour, backup heater mode,
     one-shot DHW charge, and app-write blocker toggle.
4. **MiGo Link app-write blocker** (`firmware/blockapp/`):
   - `LD_PRELOAD` shim loaded by `vg-binding_tli` when `/var/sr921/binding_tli.env` is
     present and `/var/sr921-block-app` exists. Redirects `b524`/`b555` writes from the app
     to a nonexistent D-Bus method while keeping reads and clock sync (`0x34`/`0x35`) intact.
5. **Home Assistant integration** (`ha/`):
   - `ha/packages/sr921_chauffage.yaml`: demand-driven heating control (keeps the weather
     curve), open-valve and ΔT supply/return safety guards, anti-short-cycle timers, boost
     timer, and backup heater automation.
   - `ha/www/`: Lovelace cards (`ecs-planning-card.js`, `pac-cout-card.js`,
     `radiateur-planning-card.js`).

## Identified hardware & specs

- Heat pump: **Saunier Duval GeniaSet Mono** (`0x08` HMU + `0x76` indoor module)
- Controller: **sensoCOMFORT VRC720** (`0x15`), decoded using community ebusd typespecs
  saved under `docs/ebusd/` (`08.hmu.tsp`, `15.ctlv2.tsp`, `b516_inc.tsp`, `_templates.tsp`).
