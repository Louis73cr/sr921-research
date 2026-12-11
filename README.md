# SR921 / VR921 — gateway research

Reverse-engineering notes and tooling for the **Saunier Duval MiLink v3 (SR921)**
heat-pump internet gateway, which is the twin of the **Vaillant VR921 / sensoNET**
(same Diehl Controls board, same firmware, board self-identifies as
`Vaillant VR921` / `Vaillant HEM 2.0 i.MX6`).

Goal: talk to the heat pump **locally** (read sensors, write setpoints/modes via the
eBUS) and expose it to **Home Assistant**, **without losing the Vaillant cloud** — the
stock software keeps running and stays connected. This is personal interoperability
work on owned hardware.

> **No proprietary firmware here.** The Vaillant root filesystem, kernel and binaries
> are not redistributed. This repo contains only original tooling, documentation, and
> our own add-on. All device-unique secrets (cloud cert/key, MAC, serial, EEBUS SKI)
> have been scrubbed.

## Status

| Step | State |
|------|-------|
| Board teardown & chip ID | ✅ done — [docs/HARDWARE.md](docs/HARDWARE.md) |
| Serial console located (UART1, disabled in DTB) | ✅ done |
| U-Boot access, secure boot (HAB) check | ✅ **HAB open** — [docs/BOOT.md](docs/BOOT.md) |
| Root shell via one-shot `init=/bin/sh` + in-RAM DTB patch | ✅ done |
| System map (Yocto, partitions, services, eBUS router) | ✅ done — [docs/SYSTEM.md](docs/SYSTEM.md) |
| Full eMMC backup (device-local, private) | ✅ done |
| Persistent add-on on inactive slot `p6` (SSH + OTA block + `/var` hooks) | ✅ done — [firmware/build_rootfs_p6.sh](firmware/build_rootfs_p6.sh) |
| eBUS → Home Assistant bridge (Rust D-Bus + MQTT discovery + controls) | ✅ done — [bridge/](bridge/) |
| Optional MiGo Link app-write blocker (`LD_PRELOAD` shim) | ✅ done — [firmware/blockapp/](firmware/blockapp/) |
| Home Assistant heating package & Lovelace cards | ✅ done — [ha/](ha/) |

## Hardware at a glance

- SoC: NXP **i.MX6 Solo** (`MCIMX6S5EVM10AC`), 792 MHz, 512 MiB DDR3L
- eMMC: 3.56 GiB, A/B layout (Mender OTA)
- Wi-Fi: SN8000 · Ethernet: 100 Mbit (Micrel KSZ8081 PHY + Pulse HU1288ENL)
- eBUS: 2-pin green terminal, opto-isolated (2× SFH6156) → handled by a separate MCU
- Debug: **X10**, 3 gold pads on the board edge = UART1 console, 3.3 V, 115200 8N1
- PCB: Diehl Controls, ref `0020261008`

## Architecture

```
PAC / VRC720 ──eBUS──► SR921 gateway (ebus_router)
                         ├─ Vaillant stack (cloud + app) ──► Vaillant cloud
                         │    └─ optional blockapp.so shim (blocks app writes when enabled)
                         └─ sr921-bridge (D-Bus client + passive sniff) ──MQTT──► Home Assistant
```

`sr921-bridge` is a zero-dependency static-musl Rust binary running directly on the
gateway. It registers as a client on `de.vaillant.ebus_router` over D-Bus (no external
eBUS adapter or `ebusd` add-on needed), decodes passive traffic and actively polled
counters, and exposes sensors and controls to Home Assistant via MQTT Discovery while
the Vaillant cloud stack stays online.

See [docs/ROADMAP.md](docs/ROADMAP.md) for the `p6` slot design (stock `p7` untouched
for rollback) and implementation notes.

## Layout

- `docs/` — findings: hardware, boot chain, system internals, implementation notes, and `docs/ebusd/` register specs
- `tools/` — original scripts: serial driver, U-Boot console helper, YMODEM sender
- `firmware/` — RAM-only SSH initramfs, static musl dropbear build, `p6` rootfs builder, and `blockapp/` shim
- `bridge/` — static-musl Rust eBUS → MQTT bridge (`dbus.rs` client + passive `busctl` decoder)
- `ha/` — Home Assistant package (`sr921_chauffage.yaml`) and Lovelace cards (`www/*.js`)

## License

Copyright (c) 2026 **Louis73cr** ([github.com/Louis73cr/sr921-research](https://github.com/Louis73cr/sr921-research)).

Original code and documentation (`bridge/`, `firmware/`, `tools/`, `ha/`, `docs/*.md`) are
licensed under **Creative Commons Attribution-NonCommercial 4.0 International (CC BY-NC 4.0)**
(see [LICENSE](LICENSE)):

- **Non-commercial only**: no commercial use is permitted without prior permission.
- **Attribution required**: if you reuse, adapt, or modify this work, you must credit
  **Louis73cr**, link to this repository/license, and indicate any changes made.

Third-party files remain under their own licenses: `docs/ebusd/*.tsp` are from
[john30/ebusd-configuration](https://github.com/john30/ebusd-configuration) (GPL-3.0),
and `firmware/_musl/dropbearkey` is built from Dropbear (MIT). Vaillant/Saunier Duval are
trademarks of their owners; this project is not affiliated with or endorsed by them.
