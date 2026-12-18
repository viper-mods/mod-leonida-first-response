# Changelog

## v0.5.1

Bodycam fixes (thanks, Anna):

- **Full screen.** The camera-feed frame (darkened edges) now covers the whole screen. In v0.5.0
  the whole overlay sat in a small box in the top-left corner: it was laid out for a 1920 x 1080
  screen while the game's UI draws at its own resolution (often 3840 x 2160). The layout now
  follows the game's real UI size, so it fits at any resolution and aspect ratio.
- **Data block top left, inside a safe margin.** The REC dot, BODY CAM, date and time and your
  unit and ID now sit in the top-left corner, 4% in from the edges (past the game's widest Safe
  Zone setting), so the game's own HUD doesn't cover it.
- **Hidden while paused.** The overlay and the camera-feed filter now go away while the game is
  paused (pause menu, map, loading) and come back as soon as you are back in play. The chest
  camera stays in place meanwhile.

## v0.5.0

- **New: Bodycam mode** (idea by Anna). Optional and off by default: LFR menu -> **Bodycam**, or
  bind the new `toggle_bodycam` action in the launcher.
  - **Camera-feed look**: a slight fisheye (lens distortion), lens fringes, vignette, grain and a
    slightly washed-out picture, through a screen filter of LFR's own, plus a darkened frame edge.
    Switch it off with **Camera-Feed Look** to keep only the overlay.
  - **Body camera overlay**, top right: a blinking red **REC** dot, a generic **BODY CAM** label,
    the in-game date and clock (`2026-12-18 T14:32:05`) and your unit and officer ID (your patrol
    station's callsign plus a badge number; **Officer / Unit ID** picks a new number).
  - **Camera**: *Your camera* keeps the game camera (first or third person). *Chest mount* puts the
    camera on your chest, looking where you face, with a light hand-held sway, on foot and in
    vehicles (switch back to aim).
  - **Only While On Duty** records only while you are 10-8. The bodycam steps aside during
    cutscenes and gives the camera and screen back as soon as you switch it off.
- The bodycam is part of the Law Enforcement feature (LFR -> Features).

## v0.4.0

- **3-Stage Emergency Lighting & Siren Controller**:
  - Added a 3-position slide-switch controller for emergency vehicles while on duty:
    - **Stage 0**: Off.
    - **Stage 1**: Emergency lights only (silent approach / muted siren audio).
    - **Stage 2**: Emergency lights + primary Wail siren with native traffic yield awareness.
    - **Stage 3**: Full Code-3 pattern with fast-flash secondary lighting, Yelp/Priority tone, enhanced environmental emergency light reflections, and active NPC traffic pull-over clearing ahead of your cruiser.
  - Added manual siren tone cycling (**Wail / Yelp / Priority**), **short airhorn tap**, **manual siren wind-up chirp**, **horn-over-siren** override (vehicle horn or airhorn cleanly ducks siren audio while keeping lightbar flashing), and a toggleable compact 3-position slide-switch status indicator (`LFR -> Lighting & Siren Control` and Launcher UI `viper_lfr.ui.html`).
  - Added bindable quick actions (`siren_stage_up`, `siren_stage_down`, `siren_tone_cycle`, `siren_airhorn`, `siren_windup`).
- **Patrol Stations, 10-Code Radio Dispatch & Scored Stop Career**:
  - Pick your active Leonida patrol station/agency preset in **Patrol Station, Career & Docket** or the Launcher UI: **VCPD Vice Beach Precinct**, **Leonida Keys Sheriff's Office**, **Port Gellhorn Police Dept**, or **Leonida Highway Patrol**.
  - Added authentic **10-code radio dispatch** phrasing across duty (`10-8` / `10-7`), stops (`10-11` / `10-28` / `10-29`), arrests (`10-15`), and callouts (`10-31` Crime in Progress, `10-50` Collision/Hit-and-Run, `10-80` Vehicle Pursuit, `10-29` Wanted Subject, `10-99` Officer Needs Assistance).
  - Traffic-stop decisions (**Warning**, **Citation**, **Arrest**) are now scored against the driver's actual record and update a persisted **Officer Career & Reputation** profile (Rank from Cadet to Captain, department standing, stop accuracy, bookings & court convictions).
- **Prisoner Transport, Precinct Booking Drop-Off & Court Docket**:
  - Detaining a suspect now blips the nearest Leonida precinct booking drop-off: either drive/escort the suspect within 45 m of a precinct for automatic booking, or **Call a Prisoner Transport Unit** to dispatch an AI cruiser that arrives and transfers custody.
  - Every booking files a case into the persisted **Court Docket**, which resolves over in-game time with realistic rulings (bail posted, guilty plea & probation, county jail, state prison, community service, or dismissal) and updates your career record.

## v0.3.7

- **Fixed: double presses in mod menus.** With several mods installed, one tap of an arrow key,
  Enter, the D-pad or A / Cross could count twice (moving two rows, or selecting and then closing
  the menu). Built on VIper 08494111, which stops the controller copy that older mods needed from
  being read a second time; one updated mod with a menu fixes it for every mod menu.

## v0.3.6

- **New controller chord: View + D-pad down** (hold it, 600 ms) opens the mod menus, instead of L3 + R3, which also is the game's focus mode. Change it with `pad_menu_chord` under `[viper]` in this mod's settings (for example `"L3+R3"` for the old one), and `pad_menu_hold_ms` for the hold time. Every mod uses the same chord. Arrow keys and controller buttons count once in menus. New: `game_language` under `[viper]` runs the game in any of its 13 languages, Japanese included (VIper 3b3fe10f).

## v0.3.5

- **Controller menus work alongside every other mod**: **L3 + R3** opens the newest mod's "VIper Mods" picker even when older mods are installed, and while any mod menu is open the game gets no controller or menu-key input at all (B no longer punches, D-pad up no longer opens the phone) until you let go of the buttons. Native DualSense under every runtime, LARP included (VIper 707533a1).

## v0.3.4

- **Controller menus**: this mod's menu now works with a controller, a native DualSense included. Press **L3 + R3** to open it (with several mods, pick it in the "VIper Mods" list); the D-pad or left stick moves, A / Cross selects, B / Circle goes back, LB / RB change pages, and L3 + R3 closes it. `[viper] pad_menu = false` in its settings turns this off (VIper aa18256e).

## v0.3.3

- **Fix: 911 police really come to you.** The call used to count as "arrived" after 30 seconds
  even when the patrol car was still far away (or stuck where it spawned), then said nothing was
  found. Now the patrol car starts on a street 60-150 m from you, next to the traffic already
  there, and drives to you; the call is answered only when officers are actually on scene. A car
  that gets stuck is moved to a closer street once, then the officers run the rest of the way.
  Far calls are driven in legs, so a far map waypoint works too.
- **Fix: no more wanted level for calling 911.** The "False Report Penalty" (a star when the
  police found nothing) is gone, and its menu switch with it. Calling the police never gives you
  stars.
- **Call to your waypoint is easier to find:** press 9 again within 3 seconds of a call and the
  car goes to your map waypoint instead. Still in the menu (Call 911 -> Dial 911 (Map Waypoint))
  and as the bindable `call_911_waypoint` action.
- If no unit gets through within a few minutes, the call ends with "Units couldn't get through".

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
