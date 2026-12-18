//! Bodycam mode (idea: Anna): an optional police body-camera look, off by default.
//!
//! * **Camera-feed filter**: a timecycle modifier of our own (`lfr_bodycam.xml`: barrel lens
//!   distortion for a slight fisheye, chromatic aberration, vignette, grain, a little
//!   desaturation) plus a dark vignette image drawn over the frame edges.
//! * **HUD overlay** in the style of a police body camera, top right: a blinking red REC dot,
//!   the generic `BODY CAM` label, the game's date and clock (`2026-12-18 T14:32:05`) and the
//!   officer's unit and ID (station callsign + badge number). Drawn with VIper's image layer
//!   ([`Game::show_image`]) from small glyph textures made once ([`crate::font`]).
//! * **Chest mount** (optional): a script camera riding on the player's chest, looking where the
//!   player faces, with a light hand-held sway. "Your camera" leaves the game camera alone.
//!
//! The mode runs on its own timer while it is switched on; switching it off (or unloading the
//! mod) takes every part of it off screen and gives the camera back.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use viper::camera::shake;
use viper::textures::{hash, ImageRect, RuntimeTexture, TextureDict};
use viper::{Camera, DataFile, DataFileKind, Flow, Game, Rotation, ScriptHandle, TaskId, Vec3};

use crate::{font, Shared};

/// The timecycle modifier (camera-feed filter) and the file that defines it.
const TC_NAME: &str = "lfr_bodycam";
static TC_XML: &[u8] = include_bytes!("lfr_bodycam.xml");

/// How often the bodycam updates (clock, REC blink, camera, filter).
const TICK_MS: u64 = 250;
/// REC dot blink half-period.
const BLINK_MS: u64 = 500;

/// Image ids: our own range, so other mods' images are untouched.
const ID_BASE: u32 = 0x4C46_4200;
/// Texture requests per tick (the game refuses a burst of them).
const PER_TICK: usize = 6;
/// Times a refused texture is asked for again.
const TRIES: u8 = 40;

/// The UI space images are placed in.
const UI_W: f32 = 1920.0;
const UI_H: f32 = 1080.0;
/// Glyph scale and the margin from the top-right corner.
const SCALE: f32 = 2.6;
const MARGIN: f32 = 44.0;

/// Chest mount: camera offset from the ped's root (x right, y forward, z up) and the point it
/// keeps looking at, both in the ped's own axes.
const CHEST_OFFSET: Vec3 = Vec3 { x: 0.0, y: 0.24, z: 0.36 };
const CHEST_LOOK: Vec3 = Vec3 { x: 0.0, y: 8.0, z: 0.20 };
const CHEST_FOV: f32 = 78.0;
const CHEST_SWAY: f32 = 0.35;

/// Characters the overlay needs, in white.
const WHITE_CHARS: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-:#.";
/// Characters drawn in red (the REC label).
const RED_CHARS: &str = "REC";

/// Where the bodycam camera sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mount {
    /// The game's own camera (first or third person, whatever the player uses).
    Gameplay,
    /// A camera on the player's chest.
    Chest,
}

impl Mount {
    pub fn label(self) -> &'static str {
        match self {
            Mount::Gameplay => "Your camera",
            Mount::Chest => "Chest mount",
        }
    }

    pub fn from_i64(v: i64) -> Self {
        if v == 1 {
            Mount::Chest
        } else {
            Mount::Gameplay
        }
    }

    pub fn as_i64(self) -> i64 {
        match self {
            Mount::Gameplay => 0,
            Mount::Chest => 1,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Mount::Gameplay => Mount::Chest,
            Mount::Chest => Mount::Gameplay,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Key {
    Glyph(bool, char), // (red, character)
    Dot,
    Vignette,
}

struct Tex {
    tex: RuntimeTexture,
    dict: Option<TextureDict>,
    name_hash: u32,
}

/// The overlay's textures and what it shows.
struct Overlay {
    gen: String,
    textures: BTreeMap<Key, Tex>,
    pending: Vec<(Key, u8)>,
    retries: u32,
    shown: u32,
    planned: bool,
}

impl Overlay {
    fn new(now_ms: u64) -> Self {
        // A per-copy suffix, so a hot-reloaded copy never collides with the old copy's textures
        // while the game is still freeing them.
        let gen = format!("{:x}", now_ms & 0xFFFFF);
        Self { gen, textures: BTreeMap::new(), pending: Vec::new(), retries: 0, shown: 0, planned: false }
    }

    fn name(&self, k: Key) -> String {
        let base = match k {
            Key::Glyph(red, c) => format!("lfrbc{}_{}{:02x}", self.gen, if red { 'r' } else { 'w' }, c as u32),
            Key::Dot => format!("lfrbc{}_dot", self.gen),
            Key::Vignette => format!("lfrbc{}_vig", self.gen),
        };
        if self.retries == 0 {
            base
        } else {
            format!("{base}_{}", self.retries)
        }
    }

    fn plan(&mut self) {
        if self.planned {
            return;
        }
        self.planned = true;
        self.pending.push((Key::Dot, TRIES));
        self.pending.push((Key::Vignette, TRIES));
        for c in RED_CHARS.chars() {
            self.pending.push((Key::Glyph(true, c), TRIES));
        }
        for c in WHITE_CHARS.chars() {
            self.pending.push((Key::Glyph(false, c), TRIES));
        }
    }

    fn create_some(&mut self, g: &Game<'_>) {
        let mut retry = Vec::new();
        for _ in 0..PER_TICK {
            if self.pending.is_empty() {
                break;
            }
            let (k, tries) = self.pending.remove(0);
            let Some((px, w, h)) = pixels(k) else { continue };
            let name = self.name(k);
            match g.create_texture(&name, w, h, &px) {
                Ok(tex) => {
                    self.textures.insert(k, Tex { tex, dict: None, name_hash: hash(&name) });
                }
                Err(_) if tries > 1 => retry.push((k, tries - 1)),
                Err(e) => viper::log!("LFR: bodycam texture {name} gave up: {e}"),
            }
        }
        self.pending.extend(retry);
    }

    /// Caches dictionaries of uploaded textures; re-queues failed ones under a fresh name.
    fn poll(&mut self, g: &Game<'_>) {
        let mut failed = Vec::new();
        for (k, t) in self.textures.iter_mut() {
            if t.dict.is_none() {
                if t.tex.is_ready(g) {
                    t.dict = t.tex.dict(g);
                }
                if t.dict.is_none() && t.tex.failed(g) {
                    failed.push(*k);
                }
            }
        }
        for k in failed {
            if let Some(t) = self.textures.remove(&k) {
                t.tex.release(g);
            }
            self.retries = self.retries.wrapping_add(1);
            self.pending.push((k, TRIES / 2));
        }
    }

    fn ready_count(&self) -> usize {
        self.textures.values().filter(|t| t.dict.is_some()).count()
    }

    fn get(&self, k: Key) -> Option<(TextureDict, u32)> {
        self.textures.get(&k).and_then(|t| t.dict.map(|d| (d, t.name_hash)))
    }

    /// Lays out and shows the frame; returns how many images are on screen.
    fn draw(&mut self, g: &Game<'_>, hud: &Hud) -> u32 {
        self.plan();
        if !self.pending.is_empty() {
            self.create_some(g);
        }
        self.poll(g);

        let mut images: Vec<(Key, ImageRect)> = Vec::new();
        if hud.vignette {
            images.push((Key::Vignette, ImageRect { x: 0.0, y: 0.0, width: UI_W, height: UI_H }));
        }

        let s = SCALE;
        let cw = font::CELL_W as f32 * s;
        let ch = font::CELL_H as f32 * s;
        let adv = (font::CELL_W as f32 - 1.0) * s;
        let line_h = ch + 3.0 * s;
        let right = UI_W - MARGIN;
        let mut y = MARGIN;
        for line in &hud.lines {
            let chars: usize = line.iter().map(|(_, t)| t.chars().count()).sum();
            let dot_w = if line.iter().any(|(seg, _)| *seg == Seg::Dot) { ch } else { 0.0 };
            let mut x = right - chars as f32 * adv - dot_w;
            for (seg, text) in line {
                match seg {
                    Seg::Dot => {
                        if hud.dot_on {
                            let d = ch * 0.62;
                            images.push((Key::Dot, ImageRect { x, y: y + (ch - d) / 2.0, width: d, height: d }));
                        }
                        x += dot_w;
                    }
                    Seg::Red | Seg::White => {
                        for c in text.chars() {
                            if c != ' ' {
                                let up = c.to_ascii_uppercase();
                                let red = *seg == Seg::Red && RED_CHARS.contains(up);
                                images.push((Key::Glyph(red, up), ImageRect { x, y, width: cw, height: ch }));
                            }
                            x += adv;
                        }
                    }
                }
            }
            y += line_h;
        }

        let mut id = ID_BASE;
        for (k, r) in images {
            let Some((d, name_hash)) = self.get(k) else { continue };
            if g.show_image(id, d, name_hash, r).is_ok() {
                id += 1;
            }
        }
        let used = id - ID_BASE;
        for stale in used..self.shown {
            g.hide_image(ID_BASE + stale);
        }
        self.shown = used;
        used
    }

    fn hide(&mut self, g: &Game<'_>) {
        for i in 0..self.shown {
            g.hide_image(ID_BASE + i);
        }
        self.shown = 0;
    }

    fn release(mut self, g: &Game<'_>) {
        self.hide(g);
        for (_, t) in core::mem::take(&mut self.textures) {
            t.tex.release(g);
        }
    }
}

fn pixels(k: Key) -> Option<(Vec<u8>, u32, u32)> {
    match k {
        Key::Glyph(red, c) => {
            let rgb = if red { [255, 48, 48] } else { [236, 240, 236] };
            font::rasterize(c, rgb).map(|p| (p, font::TEX_W, font::TEX_H))
        }
        Key::Dot => Some((disc(32, [235, 30, 30]), 32, 32)),
        Key::Vignette => Some((vignette(96, 54), 96, 54)),
    }
}

/// A filled disc with a soft edge.
fn disc(n: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::with_capacity((n * n * 4) as usize);
    let c = (n as f32 - 1.0) / 2.0;
    let r = n as f32 / 2.0 - 1.0;
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f32 - c, y as f32 - c);
            let d = libm_sqrt(dx * dx + dy * dy);
            let a = ((r - d + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
            out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], a]);
        }
    }
    out
}

/// Black, transparent in the middle and darkening towards the edges and corners.
fn vignette(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let nx = (x as f32 + 0.5) / w as f32 * 2.0 - 1.0;
            let ny = (y as f32 + 0.5) / h as f32 * 2.0 - 1.0;
            let r = libm_sqrt(nx * nx + ny * ny) / core::f32::consts::SQRT_2; // 0 centre, 1 corner
            let t = ((r - 0.45) / 0.55).clamp(0.0, 1.0);
            let a = (t * t * (3.0 - 2.0 * t) * 215.0) as u8;
            out.extend_from_slice(&[0, 0, 0, a]);
        }
    }
    out
}

/// `no_std` square root (Newton steps from a bit-level guess; plenty for texture maths).
fn libm_sqrt(v: f32) -> f32 {
    if v <= 0.0 {
        return 0.0;
    }
    let mut x = f32::from_bits((v.to_bits() >> 1) + 0x1FC0_0000);
    for _ in 0..4 {
        x = 0.5 * (x + v / x);
    }
    x
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Seg {
    Dot,
    Red,
    White,
}

/// One frame of the HUD.
struct Hud {
    lines: Vec<Vec<(Seg, String)>>,
    dot_on: bool,
    vignette: bool,
}

/// The HUD's text lines (pure, for tests): REC + label, date/time, unit/ID.
pub fn hud_lines(
    date: (u32, u32, u32),
    clock: (u32, u32, u32),
    agency: &str,
    callsign: &str,
    badge: u32,
) -> [String; 3] {
    let (y, mo, d) = date;
    let (h, mi, s) = clock;
    [
        String::from("BODY CAM"),
        format!("{y:04}-{mo:02}-{d:02} T{h:02}:{mi:02}:{s:02}"),
        format!("{agency} {callsign}  ID {badge:04}"),
    ]
}

/// Bodycam settings and what it has running.
pub struct Bodycam {
    pub enabled: bool,
    pub filter: bool,
    pub duty_only: bool,
    pub mount: Mount,
    pub badge: u32,
    task: Option<TaskId>,
    overlay: Option<Overlay>,
    tc_file: Option<DataFile>,
    tc_applied: bool,
    cam: Option<(Camera, ScriptHandle)>,
    active: bool,
    images: u32,
}

impl Default for Bodycam {
    fn default() -> Self {
        Self {
            enabled: false,
            filter: true,
            duty_only: false,
            mount: Mount::Gameplay,
            badge: 0,
            task: None,
            overlay: None,
            tc_file: None,
            tc_applied: false,
            cam: None,
            active: false,
            images: 0,
        }
    }
}

impl Bodycam {
    /// A new badge number (1000-9999) from a random value.
    pub fn badge_from(seed: u64) -> u32 {
        1000 + (seed % 9000) as u32
    }

    fn apply_filter(&mut self, g: &Game<'_>) {
        if self.tc_file.is_none() && !g.timecycle_modifier_defined(TC_NAME) {
            match g.load_data_bytes(DataFileKind::TimecycleModifiers, "lfr_bodycam.xml", TC_XML) {
                Ok(f) => self.tc_file = Some(f),
                Err(e) => {
                    viper::log!("LFR: bodycam filter did not load: {e}");
                    return;
                }
            }
        }
        let ours = g.timecycle_modifier_index_of(TC_NAME);
        if ours.is_some() && g.timecycle_modifier_index() == ours {
            self.tc_applied = true;
            return;
        }
        // Applied before but something else replaced it (a cutscene, another mod): leave theirs.
        if self.tc_applied && g.timecycle_modifier_index().is_some() {
            return;
        }
        match g.set_timecycle_modifier(TC_NAME) {
            Ok(()) => self.tc_applied = true,
            Err(e) => viper::log!("LFR: bodycam filter not applied: {e}"),
        }
    }

    fn clear_filter(&mut self, g: &Game<'_>) {
        if self.tc_applied {
            let ours = g.timecycle_modifier_index_of(TC_NAME);
            if ours.is_some() && g.timecycle_modifier_index() == ours {
                g.clear_timecycle_modifier();
            }
            self.tc_applied = false;
        }
    }

    fn ensure_cam(&mut self, g: &Game<'_>) {
        let Ok(p) = g.player() else { return };
        let Ok(h) = p.handle() else { return };
        if let Some((cam, on)) = self.cam {
            if on == h && cam.exists() {
                if !cam.is_rendering() && !g.cameras_rendering() {
                    let _ = g.render_cameras(&cam, 0);
                }
                return;
            }
            // The player's ped changed (model swap, respawn): build a new one on it.
            cam.destroy();
            self.cam = None;
        }
        let ent = p.entity();
        let at = p.position().unwrap_or(Vec3::new(0.0, 0.0, 0.0));
        let yaw = p.heading().unwrap_or(0.0);
        let r = (|| -> viper::Result<Camera> {
            let cam = g.create_camera(at, Rotation { pitch: 0.0, roll: 0.0, yaw }, CHEST_FOV)?;
            cam.attach_to(&ent, CHEST_OFFSET)?;
            cam.point_at(&ent, CHEST_LOOK)?;
            let _ = cam.shake(shake::HAND, CHEST_SWAY);
            g.render_cameras(&cam, 400)?;
            Ok(cam)
        })();
        match r {
            Ok(cam) => self.cam = Some((cam, h)),
            Err(e) => viper::log!("LFR: bodycam chest camera failed: {e}"),
        }
    }

    fn release_cam(&mut self, g: &Game<'_>) {
        if let Some((cam, _)) = self.cam.take() {
            if cam.is_rendering() {
                let _ = g.stop_rendering_cameras(300);
            }
            cam.destroy();
        }
    }

    /// Takes everything off screen (settings stay).
    fn stand_down(&mut self, g: &Game<'_>) {
        if let Some(o) = self.overlay.as_mut() {
            o.hide(g);
        }
        self.clear_filter(g);
        self.release_cam(g);
        self.active = false;
        self.images = 0;
    }

    /// Frees textures too (switched off, or unloading).
    fn shut_down(&mut self, g: &Game<'_>) {
        self.stand_down(g);
        if let Some(o) = self.overlay.take() {
            o.release(g);
        }
        if let Some(id) = self.task.take() {
            g.cancel(id);
        }
    }

    /// One line for logs and tests.
    pub fn status(&self, g: &Game<'_>) -> String {
        let ready = self.overlay.as_ref().map_or(0, Overlay::ready_count);
        let tc_ours = g.timecycle_modifier_index_of(TC_NAME);
        let tc_now = g.timecycle_modifier_index();
        let mut s = format!(
            "enabled={} active={} mount={} filter={} tc_defined={} tc_applied={} images={} textures_ready={}",
            self.enabled,
            self.active,
            self.mount.label(),
            self.filter,
            tc_ours.is_some(),
            tc_ours.is_some() && tc_now == tc_ours,
            self.images,
            ready
        );
        if let Ok(p) = g.player() {
            let view = g.rendered_camera();
            let pos = p.position().unwrap_or(Vec3::new(0.0, 0.0, 0.0));
            let heading = p.heading().unwrap_or(0.0);
            let d = view.position - pos;
            s += &format!(
                " cam_rendering={} cam_off=({:.2},{:.2},{:.2}) cam_yaw={:.2} ped_heading={:.2} fov={:.0}",
                self.cam.is_some_and(|(c, _)| c.is_rendering()),
                d.x,
                d.y,
                d.z,
                view.rotation.yaw,
                heading,
                view.fov
            );
        }
        s
    }
}

/// Whether the bodycam should be on screen now.
fn wanted(g: &Game<'_>, state: &Shared) -> bool {
    let st = state.borrow();
    let bc = &st.bodycam;
    bc.enabled && st.duty_enabled && (!bc.duty_only || st.on_duty) && g.player().is_ok() && !g.cutscene_active()
}

fn tick(g: &Game<'_>, state: &Shared) {
    if !wanted(g, state) {
        let mut st = state.borrow_mut();
        if st.bodycam.active {
            st.bodycam.stand_down(g);
        }
        return;
    }
    let now = g.now_ms();
    let (h, mi, s) = g.clock_time();
    let date = g.date();
    let mut st = state.borrow_mut();
    let station = st.active_station();
    let [label, stamp, unit] =
        hud_lines((date.year, date.month, date.day), (h, mi, s), station.agency_tag, station.callsign, st.bodycam.badge);
    let bc = &mut st.bodycam;
    bc.active = true;

    if bc.filter {
        bc.apply_filter(g);
    } else {
        bc.clear_filter(g);
    }
    match bc.mount {
        Mount::Chest => bc.ensure_cam(g),
        Mount::Gameplay => bc.release_cam(g),
    }

    let hud = Hud {
        lines: alloc::vec![
            alloc::vec![(Seg::Dot, String::new()), (Seg::Red, String::from("REC ")), (Seg::White, label)],
            alloc::vec![(Seg::White, stamp)],
            alloc::vec![(Seg::White, unit)],
        ],
        dot_on: (now / BLINK_MS) % 2 == 0,
        vignette: bc.filter,
    };
    let overlay = bc.overlay.get_or_insert_with(|| Overlay::new(now));
    bc.images = overlay.draw(g, &hud);
}

/// Starts or stops the bodycam timer to match the setting.
pub fn sync(g: &Game<'_>, state: &Shared) {
    let enabled = state.borrow().bodycam.enabled;
    if !enabled {
        state.borrow_mut().bodycam.shut_down(g);
        return;
    }
    if state.borrow().bodycam.task.is_some() {
        return;
    }
    let st = state.clone();
    let id = g.every(TICK_MS, move |g| {
        tick(g, &st);
        Ok(Flow::Continue)
    });
    state.borrow_mut().bodycam.task = Some(id);
}

/// Switches the mode on or off and saves.
pub fn set_enabled(g: &Game<'_>, state: &Shared, on: bool) {
    {
        let mut st = state.borrow_mut();
        st.bodycam.enabled = on;
        if on && st.bodycam.badge == 0 {
            let seed = st.next_rand(g.now_ms() ^ 0xB0DC);
            st.bodycam.badge = Bodycam::badge_from(seed);
        }
    }
    sync(g, state);
    crate::save_settings(g, state);
    let _ = g.notify(if on {
        "LFR: Bodycam ON (REC). Switch it off in LFR -> Bodycam."
    } else {
        "LFR: Bodycam OFF."
    });
}

/// Unload: everything off screen, textures freed, the camera given back.
pub fn unload(g: &Game<'_>, state: &Shared) {
    state.borrow_mut().bodycam.shut_down(g);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_text_fits_the_font() {
        let lines = hud_lines((2026, 12, 18), (9, 5, 7), "VCPD", "1-ADAM-12", 417);
        assert_eq!(lines[0], "BODY CAM");
        assert_eq!(lines[1], "2026-12-18 T09:05:07");
        assert_eq!(lines[2], "VCPD 1-ADAM-12  ID 0417");
        for l in &lines {
            for c in l.chars().filter(|c| *c != ' ') {
                assert!(WHITE_CHARS.contains(c.to_ascii_uppercase()), "{c} missing from the overlay font");
                assert!(font::glyph(c).is_some());
            }
        }
        for c in RED_CHARS.chars() {
            assert!(font::glyph(c).is_some());
        }
    }

    #[test]
    fn station_labels_fit_the_font() {
        for s in crate::career::STATIONS {
            for c in s.agency_tag.chars().chain(s.callsign.chars()).filter(|c| *c != ' ') {
                assert!(WHITE_CHARS.contains(c.to_ascii_uppercase()), "{c} in {}", s.id);
            }
        }
    }

    #[test]
    fn textures_have_the_right_size_and_shape() {
        let v = vignette(96, 54);
        assert_eq!(v.len(), 96 * 54 * 4);
        let centre = ((27 * 96 + 48) * 4 + 3) as usize;
        assert_eq!(v[centre], 0, "clear in the middle");
        assert!(v[3] > 180, "dark in the corner");
        let d = disc(32, [255, 0, 0]);
        assert_eq!(d.len(), 32 * 32 * 4);
        assert_eq!(d[3], 0);
        assert_eq!(d[((16 * 32 + 16) * 4 + 3) as usize], 255);
    }

    #[test]
    fn mount_round_trips_and_badges_are_four_digits() {
        for m in [Mount::Gameplay, Mount::Chest] {
            assert_eq!(Mount::from_i64(m.as_i64()), m);
            assert_ne!(m.next(), m);
        }
        for seed in [0u64, 1, 8999, 9000, u64::MAX] {
            let b = Bodycam::badge_from(seed);
            assert!((1000..=9999).contains(&b));
        }
        assert!((libm_sqrt(2.0) - core::f32::consts::SQRT_2).abs() < 1e-5);
    }
}
