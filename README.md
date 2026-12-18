# Leonida First Response (LFR)

A full law enforcement career for GTA VI: choose a Leonida patrol station, go on duty, run a
3-stage emergency lighting & siren controller, conduct scored traffic stops, detain and transport
suspects to precinct booking (or call a Prisoner Transport Unit), track rulings in the Court
Docket, answer 10-code radio dispatch callouts, call AI police backup, and record it all in the
optional Bodycam mode. Off duty, call 911 (9)
to send police to you or to your map waypoint.

Everything is in one menu (the launcher assigns its key), plus a Launcher configuration page
(`viper_lfr.ui.html`). LFR -> Features turns each part (Law Enforcement, Call 911) on or off.

| Action | Default key | What it does |
| --- | --- | --- |
| `menu` | assigned by the launcher | the LFR menu |
| `call_911` | 9 | off duty: police to your location; on duty: Local Patrol backup |
| `call_911_waypoint` | none | police to your map waypoint (a distraction) |
| `toggle_duty`, `traffic_stop`, `detain_ped`, `request_callout` | none | law enforcement quick actions |
| `toggle_bodycam` | none | Bodycam mode on / off (camera-feed look, REC / BODY CAM / date-time / unit ID overlay, optional chest mount) |
| `siren_stage_up`, `siren_stage_down`, `siren_tone_cycle`, `siren_airhorn`, `siren_windup` | none | 3-stage emergency lighting & siren controls |

Version 0.3.0 merged the Call 911 (Police Dispatch) mod into LFR and carries its settings over.

A [VIper](https://github.com/viper-community/viper) mod for GTA VI. Install it from the mod store
in the VIper launcher.

## Building

```sh
rustup target add x86_64-pc-windows-msvc
cargo build --release --locked
```

The DLL is `target/x86_64-pc-windows-msvc/release/viper_lfr.dll`.

## Releasing

Bump `version` in `Cargo.toml`, add a `## v<version>` section to `CHANGELOG.md`, and merge the
change into `main` through a pull request. GitHub Actions builds and attests the DLL, and the
VIper marketplace publishes it after its checks. See
[docs/mod-repos.md](https://github.com/viper-community/viper/blob/main/docs/mod-repos.md).

Don't edit `.github/` or `CODEOWNERS`: they come from the VIper template.

## License

GPL-3.0-or-later. See `LICENSE`.

## Credits

- **Sore But Whole** (`@sore_but_whole`, [Discord](https://discord.com/users/440303294829821953)) — original Leonida First Response (LFR) request, name & playtesting
- **Anna** ([Draythianna](https://github.com/Draythianna)) — Bodycam mode idea
- **deidarazika** (`@davii02_`, [Discord](https://discord.com/users/734985859191013510)) — Call 911 request (merged into LFR)
