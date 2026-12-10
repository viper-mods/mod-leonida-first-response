# Changelog

## v0.3.2

- **Fix: no more crash when the menu opens.** The previous release was built on a VIper menu change (text that shrinks to fit) that made the game crash with a "device removed" error whenever this mod's menu opened. The menu is back to the VIper 0.2.24 one; your keys and settings are kept (VIper 8711262f).

## v0.3.1

- Built on VIper framework 9d713180: menu text that is too long now shrinks, then ends in "…".
- New default key for Call 911: **9** (the digit-row 9, was Alt+9). Keyboard and Mouse Settings
  uses Alt to switch shoulders, so Alt+9 also did that. A key still on Alt+9 (which this mod and
  the Call 911 mod wrote into their settings files) moves to 9 once, in the same game; a key you
  set yourself stays, also one carried over from the Call 911 mod. The menu shows the key you
  actually have.
- Shorter page titles so they fit: "Leonida First Response" (no version number) and "Vehicles &
  Equipment".

## v0.3.0

- **Call 911 is now part of LFR.** The Call 911 (Police Dispatch) mod is merged into this one, so
  you need only LFR. Remove the separate Call 911 mod if you still have it installed: both bind
  Alt+9.
  - Off duty, Alt+9 (or LFR menu -> Call 911) sends police to your location; "Dial 911 (Map
    Waypoint - Distraction)" sends them to your waypoint. Officers engage real threats, clear the
    scene if you left, and give one wanted star for a false report if that penalty is on.
  - On duty, Alt+9 radios for a Local Patrol backup unit instead (also in AI Police Backup).
  - No false report penalty while on duty.
  - New unbound action `call_911_waypoint` for the waypoint call.
- One police spawn system for backup and 911 units: same vehicle pick (police and sheriff road
  cars), officers, weapons and Code 3 drive-in.
- One menu: the Call 911 settings are a section of the LFR menu, and a new **Features** page has a
  switch for each part (Law Enforcement, Call 911), so you can turn off the part you don't use.
  The menu now updates live (duty, dispatch and backup status).
- Settings carried over on first start: Call 911's False Report Penalty, Units Per Call and Call
  Cooldown, and your Call 911 key if you rebound it. LFR's own settings stay as they were.
- Hotkeys: unchanged. `call_911` stays Alt+9; the LFR quick actions stay unbound. The Call 911
  mod's own menu key is gone (its menu is now LFR -> Call 911).
- Fixes: the False Report Penalty toggle now saves (it reverted before); 911 officers and
  vehicles are never picked as traffic stop or detain targets; police no longer ignore you after
  you go off duty; officers and loadouts never get a flare or stun gun as their gun.

## v0.2.0

- First release built from this repository (moved out of the VIper monorepo, where it was
  `mods/examples/leonida-first-response`). Same behaviour as the store's v0.2.0.
