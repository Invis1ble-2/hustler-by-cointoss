//! DLSS as the game meets it: the functions it calls for FidelityFX, and which of its two upscalers it takes.
//!
//! The wiring follows LMB 0.8.1 (`apps/larp` and `larp-gpu`, GPL-3.0-or-later; larp-more-better and those it credits).
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Instant;

use larp_game::settings::Target;

use super::ffx::{self, Create, Dispatch};
use super::ngx::{Feature, Ngx, PRESET_E, Picture};
use crate::render::{self, Recorder};
use crate::streamline::{self, Scene};

const ERROR: u32 = 1;
/// The engine's upscalers: its own temporal one, and FidelityFX.
const OWN: u32 = 6;
const FIDELITY: u32 = 7;
/// Of the engine's caps: the card can do what FidelityFX wants.
const CAPABLE: u8 = 0x40;
/// "quality": the part of the output's width and height that is drawn if nothing is asked for.
const QUALITY: f64 = 2.0 / 3.0;
/// The engine lights its picture in squares of so many pixels.
const GRID: i32 = 16;

static NGX: OnceLock<Arc<Ngx>> = OnceLock::new();

/// Whether DLSS answers in this run. It is so from the start or never.
pub(crate) fn ready() -> bool {
    NGX.get().is_some()
}

#[cfg(test)]
fn asked(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim().eq_ignore_ascii_case("dlss"))
}

/// The part that an `upscaler_mode` name asks for, by the names the settings have for it ("native" is DLAA); `None`: there is no such name.
#[cfg(test)]
fn scale(value: Option<&str>) -> Option<f64> {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else { return Some(QUALITY) };
    let mode = larp_game::settings::SETTINGS.iter().find(|s| s.key == "upscaler_mode")?;
    // (The settings' numbers are cut short.)
    let choice = mode.choices.iter().find(|c| c.text.eq_ignore_ascii_case(value))?;
    Some(choice.value as f64)
}

static SCALE: AtomicU64 = AtomicU64::new(0);
static PRESET: AtomicU32 = AtomicU32::new(PRESET_E);

fn scale_now() -> f64 {
    let bits = SCALE.load(Relaxed);
    if bits == 0 { QUALITY } else { f64::from_bits(bits) }
}

fn preset_now() -> u32 {
    PRESET.load(Relaxed)
}

/// Applies a changed `upscaler_mode` choice without restarting.
pub(crate) fn set_scale(scale: f64) {
    SCALE.store(scale.to_bits(), Relaxed);
}

/// Applies a changed `dlss_preset` choice without restarting.
pub(crate) fn set_preset(preset: u32) {
    PRESET.store(preset.clamp(1, 15), Relaxed);
}

fn preset_letter(preset: u32) -> char {
    char::from(b'A' + (preset.clamp(1, 15) as u8 - 1))
}

/// Starts DLSS if `upscaler = dlss` in `settings.ini` (or `LARP_UPSCALER=dlss`) asks for it. Whatever is wrong, the game has its own upscaler then, and
/// the log says why. Behind the card, and before the engine is changed.
pub(crate) fn start(program: &Path, data: &Path) {
    if crate::settings::wanted(Target::Upscaler) != Some(1.0) {
        return;
    }
    let started = render::device().ok_or_else(|| "there is no device".to_owned()).and_then(|device| Ngx::start(&device, &program.join("dlss"), data));
    match started {
        Ok(ngx) => {
            let _ = NGX.set(Arc::new(ngx));
            tracing::info!(
                "DLSS: it is there; {:.3} of the output's width and height is drawn (1: DLAA), preset {}",
                scale_now(),
                preset_letter(preset_now())
            );
        }
        Err(why) => tracing::warn!("DLSS: not in this run, the game's own upscaler (TAA) stays: {why}"),
    }
}

/// Which upscaler the engine takes, of what it picked.
pub(crate) fn pick(picked: u32, caps: u8, ready: bool) -> u32 {
    let answer = match (picked, ready) {
        (OWN, true) if caps & CAPABLE != 0 => FIDELITY,
        // (Of the smaller console's there is only the console's program.)
        (FIDELITY, false) => OWN,
        (other, _) => other,
    };
    if ready {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::info!("DLSS: the engine picked upscaler {picked} (caps {caps:#x}) and gets {answer} (7: DLSS, 6: its own TAA)");
        }
    }
    answer
}

/// How large the engine draws for an output of this size.
pub(crate) fn render_size(output: [i32; 2]) -> [i32; 2] {
    let scale = scale_now();
    let drawn = size(output, scale);
    let mut last = lock(&SHOWN_SIZE);
    if *last != Some((output, drawn)) {
        *last = Some((output, drawn));
        tracing::info!("DLSS: output {output:?} is drawn at {drawn:?} (scale {scale:.3})");
    }
    drawn
}

static SHOWN_SIZE: Mutex<Option<([i32; 2], [i32; 2])>> = Mutex::new(None);

fn size(output: [i32; 2], scale: f64) -> [i32; 2] {
    // (Without scaling it is every line, also of an output that is no whole number of squares.)
    let grid = if scale == 1.0 { 1 } else { GRID };
    output.map(|side| (((f64::from(side) * scale / f64::from(grid)).round() as i32).min(side / grid)).max(1) * grid)
}

/// Ours in the place of a function of the FidelityFX library.
pub(crate) fn function(name: &str) -> Option<usize> {
    match name {
        "ffxCreateContext" => Some(create as *const () as usize),
        "ffxDestroyContext" => Some(destroy as *const () as usize),
        "ffxQuery" => Some(query as *const () as usize),
        "ffxDispatch" => Some(dispatch as *const () as usize),
        _ => None,
    }
}

/// What the engine has as its FidelityFX context.
struct Context {
    of: Create,
    feature: Mutex<Option<Feature>>,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Features nobody wants any more, until the card is through with what was begun before that.
static LEFT: Mutex<Vec<(Instant, Feature)>> = Mutex::new(Vec::new());

fn leave(feature: Option<Feature>) {
    let gone: Vec<_> = {
        let mut left = lock(&LEFT);
        left.extend(feature.map(|f| (Instant::now(), f)));
        left.extract_if(.., |(when, _)| render::through(*when)).collect()
    };
    drop(gone);
}

/// The least and the greatest place within a pixel that pictures were drawn at, across and down. DLSS makes its detail of their being different.
struct Places([f32; 4]);
static PLACES: Mutex<Places> = Mutex::new(Places::NONE);

impl Places {
    const NONE: Places = Places([f32::MAX, f32::MIN, f32::MAX, f32::MIN]);

    fn add(&mut self, [x, y]: [f32; 2]) {
        let [a, b, c, d] = self.0;
        self.0 = [a.min(x), b.max(x), c.min(y), d.max(y)];
    }

    /// Whether they go through a good part of a pixel both ways.
    fn wander(&self) -> bool {
        let [a, b, c, d] = self.0;
        b - a > 0.5 && d - c > 0.5
    }
}

/// Says a thing the first time only.
fn once(said: &AtomicBool, why: impl FnOnce() -> String) {
    if !said.swap(true, Relaxed) {
        tracing::warn!("DLSS: {}", why());
    }
}

extern "system" fn create(to: *mut *mut c_void, desc: *const u8, _memory: *const c_void) -> u32 {
    if to.is_null() {
        return ffx::PARAMETER;
    }
    // SAFETY: the engine's call: a description of FidelityFX's, and the place for its context.
    match unsafe { Create::read(desc) } {
        Ok(of) => {
            tracing::info!("DLSS: the game makes its upscaler: {of:?}");
            let context = Box::new(Context { of, feature: Mutex::default() });
            // SAFETY: as above.
            unsafe { to.write(Box::into_raw(context).cast()) };
            ffx::OK
        }
        Err(code) => {
            static SAID: AtomicBool = AtomicBool::new(false);
            once(&SAID, || format!("an upscaler of a kind that is not known here ({code})"));
            code
        }
    }
}

extern "system" fn destroy(at: *mut *mut c_void, _memory: *const c_void) -> u32 {
    // SAFETY: the engine's place for its context, with what `create` put there.
    let context = if at.is_null() { std::ptr::null_mut() } else { unsafe { at.replace(std::ptr::null_mut()) } };
    if context.is_null() {
        return ffx::PARAMETER;
    }
    // SAFETY: as above; the engine is done with it.
    let context = unsafe { Box::from_raw(context.cast::<Context>()) };
    leave(context.feature.into_inner().unwrap_or_else(PoisonError::into_inner));
    ffx::OK
}

extern "system" fn query(_at: *mut *mut c_void, desc: *mut u8) -> u32 {
    // SAFETY: the engine's call: a description with places for the answers.
    let code = unsafe { ffx::answer(desc) };
    if code != ffx::OK {
        static SAID: AtomicBool = AtomicBool::new(false);
        once(&SAID, || format!("a question that is not answered ({code})"));
    }
    code
}

extern "system" fn dispatch(at: *mut *mut c_void, desc: *const u8) -> u32 {
    static MADE: AtomicU64 = AtomicU64::new(0);
    static FAILED: AtomicU64 = AtomicU64::new(0);
    // SAFETY: the engine's place for its context, with what `create` put there; it lives until `destroy`.
    let context = unsafe { at.as_ref().and_then(|c| c.cast::<Context>().as_ref()) };
    let Some(context) = context else { return ffx::PARAMETER };
    // SAFETY: the engine's call.
    let of = match unsafe { Dispatch::read(desc) } {
        Ok(of) => of,
        Err(code) => return code,
    };
    let mut done = Err("it stopped in the middle".to_owned());
    if !render::for_list(of.list, |r| done = picture(r, context, &of)) {
        done = Err(format!("the list {:#x} is of no context that is known", of.list));
    }
    leave(None);
    match done {
        Ok(()) => {
            let n = MADE.fetch_add(1, Relaxed) + 1;
            let mut places = lock(&PLACES);
            places.add(of.jitter);
            if n == 1 || n == 200 || n.is_multiple_of(3000) {
                let well = if n == 1 { "only one yet" } else if places.wander() { "they wander as they should" } else { "THEY HARDLY WANDER" };
                tracing::info!("DLSS: {n} pictures made, {} failed; places within a pixel {:?}: {well}", FAILED.load(Relaxed), places.0);
                *places = Places::NONE;
            }
            ffx::OK
        }
        Err(why) => {
            FAILED.fetch_add(1, Relaxed);
            static SAID: AtomicBool = AtomicBool::new(false);
            once(&SAID, || format!("a picture is missing: {why}. What the game said: {of:?}"));
            ERROR
        }
    }
}

/// Records one picture into the engine's context.
fn picture(r: &mut Recorder, context: &Context, of: &Dispatch) -> Result<(), String> {
    let ngx = NGX.get().ok_or("it was never started")?;
    let output = if of.upscale.contains(&0) { context.of.most_output } else { of.upscale };
    r.end();
    // SAFETY: the engine's call, on the thread that has the context.
    unsafe { r.barriers() };
    let renderer = r.renderer();
    let texture = |object: usize, written: bool, what: &str| renderer.texture(object, written).ok_or_else(|| format!("no texture for the {what} ({object:#x})"));
    let colour = texture(of.colour, false, "colour")?;
    let depth = texture(of.depth, false, "depth")?;
    let motion = texture(of.motion, false, "motion")?;
    let exposure = (of.exposure != 0).then(|| texture(of.exposure, false, "exposure")).transpose()?;
    let to = texture(of.output, true, "output")?;
    let mut feature = lock(&context.feature);
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        let formats = [&colour, &depth, &motion, &to].map(|t| t.format);
        tracing::info!("DLSS: the first picture: {of:?}; formats of colour, depth, motion and output: {formats:?}, exposure {:?}", exposure.as_ref().map(|t| t.format));
    }
    let preset = preset_now();
    let fits = feature.as_ref().is_some_and(|f| f.render == of.render && f.output == output && f.preset == preset);
    if !fits {
        leave(feature.take());
    }
    let textures: Vec<_> = [Some(&colour), Some(&depth), Some(&motion), exposure.as_ref(), Some(&to)].into_iter().flatten().cloned().collect();
    let mut done = Ok(());
    // SAFETY: as above.
    let recorded = unsafe {
        r.aside(&textures, |list| {
            done = (|| {
                if feature.is_none() {
                    *feature = Some(ngx.feature(list, &context.of, of.render, output, preset)?);
                    tracing::info!("DLSS: made for {:?} to {output:?} (preset {})", of.render, preset_letter(preset));
                }
                let feature = feature.as_ref().ok_or("it is not made")?;
                let picture = Picture {
                    colour: &colour.resource,
                    depth: &depth.resource,
                    motion: &motion.resource,
                    exposure: exposure.as_ref().map(|t| &t.resource),
                    output: &to.resource,
                    jitter: of.jitter,
                    motion_scale: of.motion_scale,
                    render: of.render,
                    pre_exposure: of.pre_exposure,
                    frame_ms: of.frame_ms,
                    reset: of.reset || !fits,
                };
                feature.evaluate(list, &picture)?;
                let scene = Scene {
                    drawn: of.render,
                    jitter: of.jitter,
                    motion_scale: of.motion_scale,
                    planes: of.planes,
                    angle: of.angle,
                    depth_inverted: context.of.depth_inverted,
                    motion_jittered: context.of.jittered_motion,
                    reset: picture.reset,
                };
                streamline::describe(list, &depth.resource, &motion.resource, &scene);
                Ok(())
            })();
        })
    };
    if recorded { done } else { Err("there is no list for it".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_dlss_asks_for_it() {
        assert!(asked(Some("dlss")) && asked(Some(" DLSS ")));
        for other in [None, Some(""), Some("off"), Some("fsr"), Some("1")] {
            assert!(!asked(other), "{other:?}");
        }
    }

    #[test]
    fn the_engine_gets_dlss_only_where_it_is_ready() {
        assert_eq!(pick(6, 0x40, true), 7);
        assert_eq!(pick(7, 0x40, true), 7);
        assert_eq!(pick(6, 0x00, true), 6);
        assert_eq!(pick(6, 0x40, false), 6);
        assert_eq!(pick(7, 0x40, false), 6);
        for other in [0, 1, 5, 8] {
            assert_eq!((pick(other, 0x40, true), pick(other, 0x40, false)), (other, other));
        }
    }

    #[test]
    fn places_that_stay_are_noticed() {
        let mut p = Places::NONE;
        assert!(!p.wander());
        (0..18).for_each(|_| p.add([-0.0, -0.0]));
        assert!(!p.wander());
        p.add([-0.4, -0.45]);
        p.add([0.4, 0.1]);
        assert!(p.wander());
        assert_eq!(p.0, [-0.4, 0.4, -0.45, 0.1]);
    }

    #[test]
    fn each_mode_has_its_size() {
        let of = |mode, output| size(output, scale(mode).unwrap());
        assert_eq!(of(None, [3840, 2160]), [2560, 1440]);
        assert_eq!(of(Some("quality"), [2560, 1440]), [1712, 960]);
        assert_eq!(of(Some(" Native "), [3840, 2160]), [3840, 2160]);
        assert_eq!(of(Some("native"), [1920, 1080]), [1920, 1080]);
        assert_eq!(of(Some("balanced"), [3840, 2160]), [2224, 1248]);
        assert_eq!(of(Some("performance"), [3840, 2160]), [1920, 1088]);
        assert_eq!(of(None, [8, 8]), [16, 16]);
        assert_eq!(scale(Some("best")), None);
    }

    #[test]
    fn the_game_may_say_nothing_at_all() {
        let nowhere = std::ptr::null_mut();
        assert_eq!(create(nowhere, std::ptr::null(), std::ptr::null()), ffx::PARAMETER);
        assert_eq!(destroy(nowhere, std::ptr::null()), ffx::PARAMETER);
        assert_eq!(dispatch(nowhere, std::ptr::null()), ffx::PARAMETER);
        assert_eq!(query(nowhere, std::ptr::null_mut()), ffx::PARAMETER);
        let mut empty = std::ptr::null_mut();
        assert_eq!(destroy(&mut empty, std::ptr::null()), ffx::PARAMETER);
        assert_eq!(dispatch(&mut empty, std::ptr::null()), ffx::PARAMETER);
        assert_eq!(function("ffxConfigure"), None);
    }
}
