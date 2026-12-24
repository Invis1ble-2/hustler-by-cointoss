//! NVIDIA's Reflex and DLSS frame generation, through Streamline.
//!
//! Reflex holds the engine's update back until the card can take what it makes, so what the player does is read as late as can be. Frame generation
//! shows pictures between two of the engine's: it takes over the window's buffers ([`factory`]), and wants with each picture how far away everything
//! in it is and where it moved ([`describe`]), which is said where DLSS is given the same. Both know a frame by its number, which has to come along
//! from the engine's update to the present ([`numbers`]).
//!
//! `settings.ini` (F10 Picture): `reflex=off|on|boost`, `frame_generation=off|2x|3x|4x`; the same may be given as `LARP_REFLEX` and
//! `LARP_FRAME_GENERATION` in the environment. NVIDIA's libraries lie in the folder `streamline` beside the program. Whatever is
//! missing: the game goes without, and the log says why.
//!
//! After skodar's work in LMB 0.8.1 (`larp-gpu`'s `slfg.rs`, `reflex.rs` and `dlssfg.rs`, GPL-3.0-or-later; larp-more-better and those it credits).
//! Other than there, the library takes its copies of depth and motion in the list DLSS is in, and none are made of ours.
mod abi;
mod numbers;
mod skodar;

use std::ffi::{CStr, c_char, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::Win32::Graphics::Dxgi::IDXGIFactory2;
use windows::core::Interface;

use larp_game::settings::Target;

pub(crate) use numbers::{built, drawn, posted, ticked, ticks};

const INTERPOSER: &str = "sl.interposer.dll";
/// Frame generation knows one picture.
const VIEW: abi::ViewportHandle = abi::ViewportHandle::new(0);

/// What the player wants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Wish {
    /// 0: no Reflex, 1: Reflex, 2: with the card at its highest clock.
    reflex: u32,
    /// Pictures made between two of the engine's.
    between: u32,
    /// Frame generation goes through Skodar's own proxy swap chain and device queue.
    skodar: bool,
}

impl Wish {
    /// What the player chose in the settings (or the environment over them).
    fn now() -> Wish {
        let between = crate::settings::wanted(Target::FrameGeneration).map_or(0, |v| v.round().clamp(0.0, 3.0) as u32);
        let reflex = reflex_chosen();
        // (There is no frame generation without it.)
        let reflex = if between > 0 && reflex == 0 { 1 } else { reflex };
        // (The generator is chosen before start and stays for the whole run; frame generation itself switches live.)
        let skodar = crate::settings::wanted(Target::FrameGenerator).is_some_and(|v| (v - 5.0).abs() < 0.5);
        Wish { reflex, between, skodar }
    }

    #[cfg(test)]
    fn of(reflex: Option<&str>, generation: Option<&str>) -> Wish {
        let word = |v: Option<&str>| v.map(|v| v.trim().to_ascii_lowercase()).unwrap_or_default();
        let between = match word(generation).as_str() {
            "2x" => 1,
            "3x" => 2,
            "4x" => 3,
            _ => 0,
        };
        let reflex = match word(reflex).as_str() {
            "on" | "1" => 1,
            "boost" | "2" => 2,
            // (There is no frame generation without it.)
            _ => u32::from(between > 0),
        };
        Wish { reflex, between, skodar: false }
    }
}

/// The library's own functions.
struct Library {
    set_device: abi::SlSetD3DDevice,
    function: abi::SlGetFeatureFunction,
    token: abi::SlGetNewFrameToken,
    constants: abi::SlSetConstants,
    tag: abi::SlSetTagForFrame,
    upgrade: abi::SlUpgradeInterface,
}

/// Those of its parts.
struct Parts {
    options: abi::SlDlssgSetOptions,
    state: abi::SlDlssgGetState,
    reflex: abi::SlReflexSetOptions,
    sleep: abi::SlReflexSleep,
    mark: abi::SlPclSetMarker,
}

static WISH: OnceLock<Wish> = OnceLock::new();
static LIBRARY: OnceLock<Library> = OnceLock::new();
static PARTS: OnceLock<Parts> = OnceLock::new();
/// Pictures between the engine's now (0 off), and the Reflex choice now (0 off, 1 on, 2 boost).
static BETWEEN: AtomicU32 = AtomicU32::new(0);
static REFLEX_WANTED: AtomicU32 = AtomicU32::new(0);

fn reflex_chosen() -> u32 {
    crate::settings::wanted(Target::Reflex).map_or(0, |v| v.round().clamp(0.0, 2.0) as u32)
}

fn between_now() -> u32 {
    BETWEEN.load(Relaxed)
}

/// Frame generation needs Reflex, so Reflex is at least on while it is.
fn effective_reflex() -> u32 {
    let wanted = REFLEX_WANTED.load(Relaxed);
    if between_now() > 0 && wanted == 0 { 1 } else { wanted }
}

/// Applies a changed `frame_generation` choice without restarting.
pub(crate) fn set_frame_generation(between: u32) {
    BETWEEN.store(between.min(3), Relaxed);
    apply_reflex();
}

/// Applies a changed `reflex` choice without restarting.
pub(crate) fn set_reflex(wanted: u32) {
    REFLEX_WANTED.store(wanted.min(2), Relaxed);
    apply_reflex();
}

fn apply_reflex() {
    let mode = effective_reflex();
    if skodar_mode() {
        skodar::set_reflex(mode);
    } else if let Some(parts) = PARTS.get() {
        let options = abi::ReflexOptions {
            base: abi::BaseStructure::new(abi::REFLEX_OPTIONS, 1),
            mode,
            frame_limit_us: 0,
            use_markers_to_optimize: false,
            virtual_key: 0,
            id_thread: 0,
        };
        // SAFETY: the library's function, and options that live for the call.
        let code = unsafe { (parts.reflex)(&options) };
        tracing::info!(mode, code, result = abi::result_name(code), "Streamline: Reflex switched");
    }
}

/// Whether Reflex is there in this run. It is from the start or never.
pub(crate) fn there() -> bool {
    if skodar_mode() {
        skodar::reflex_ready()
    } else {
        PARTS.get().is_some()
    }
}

fn skodar_mode() -> bool {
    WISH.get().is_some_and(|w| w.skodar)
}

fn generates() -> bool {
    there() && between_now() > 0
}

/// Loads the library before there is a device. It is loaded even when Reflex and frame generation start off, so both can be
/// switched on from the F10 menu later without a restart.
pub(crate) fn start(program: &Path) {
    let wish = Wish::now();
    BETWEEN.store(wish.between, Relaxed);
    REFLEX_WANTED.store(reflex_chosen(), Relaxed);
    if wish.skodar {
        let _ = WISH.set(wish);
        skodar::start(program, effective_reflex());
    } else {
        begin(program, wish);
    }
}

fn begin(program: &Path, wish: Wish) {
    let _ = WISH.set(wish);
    if let Err(why) = load(program) {
        tracing::warn!("Streamline: no Reflex and no frame generation in this run: {why}");
    }
}

fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn load(program: &Path) -> Result<(), String> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    let folder = std::path::absolute(program.join("streamline")).map_err(|e| e.to_string())?;
    let file = folder.join(INTERPOSER);
    if !file.is_file() {
        return Err(format!("there is no {}", file.display()));
    }
    // SAFETY: a whole path; its own folder and the system's are looked in for what it needs, and no others.
    let library = unsafe { LoadLibraryExW(wide(&file).as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if library.is_null() {
        return Err(format!("{}: {}", file.display(), std::io::Error::last_os_error()));
    }
    // SAFETY: a library that stays, and whole names.
    let find = |name: &CStr| unsafe { GetProcAddress(library, name.as_ptr().cast()) }.map(|f| f as usize).ok_or_else(|| format!("{INTERPOSER} has no {}", name.to_string_lossy()));
    // SAFETY: the library's functions, with the signatures of its headers.
    let (init, all) = unsafe {
        (
            std::mem::transmute::<usize, abi::SlInit>(find(c"slInit")?),
            Library {
                set_device: std::mem::transmute::<usize, abi::SlSetD3DDevice>(find(c"slSetD3DDevice")?),
                function: std::mem::transmute::<usize, abi::SlGetFeatureFunction>(find(c"slGetFeatureFunction")?),
                token: std::mem::transmute::<usize, abi::SlGetNewFrameToken>(find(c"slGetNewFrameToken")?),
                constants: std::mem::transmute::<usize, abi::SlSetConstants>(find(c"slSetConstants")?),
                tag: std::mem::transmute::<usize, abi::SlSetTagForFrame>(find(c"slSetTagForFrame")?),
                upgrade: std::mem::transmute::<usize, abi::SlUpgradeInterface>(find(c"slUpgradeInterface")?),
            },
        )
    };
    let features = [abi::FEATURE_DLSS_G, abi::FEATURE_REFLEX, abi::FEATURE_PCL];
    // (NGX is there once for all of us, and looks for DLSS too only where it is told to when it starts, which is here: [`crate::dlss`] finds none otherwise.)
    let dlss = std::path::absolute(program.join("dlss")).map_err(|e| e.to_string())?;
    let folders = [wide(&folder), wide(&dlss)];
    let folders = folders.each_ref().map(|f| f.as_ptr());
    let preferences = abi::Preferences {
        base: abi::BaseStructure::new(abi::PREFERENCES, 1),
        show_console: false,
        log_level: abi::LOG_DEFAULT,
        paths_to_plugins: folders.as_ptr(),
        num_paths_to_plugins: folders.len() as u32,
        path_to_logs_and_data: std::ptr::null(),
        allocate_callback: std::ptr::null(),
        release_callback: std::ptr::null(),
        log_message_callback: Some(said),
        // (The device and the queue stay as they are; only the window's buffers become the library's.)
        flags: abi::DISABLE_CL_STATE_TRACKING | abi::USE_MANUAL_HOOKING | abi::USE_FRAME_BASED_RESOURCE_TAGGING | abi::DISABLE_DEBUG_TEXT,
        features_to_load: features.as_ptr(),
        num_features_to_load: features.len() as u32,
        application_id: 0,
        engine: abi::ENGINE_CUSTOM,
        engine_version: c"1.0".as_ptr(),
        project_id: c"0b6c8f0e-6f0f-4c39-8f5e-6a4b7f1d2c93".as_ptr(),
        render_api: abi::RENDER_API_D3D12,
    };
    // SAFETY: the library's function; what it is given lives for the call.
    checked(unsafe { init(&preferences, abi::SDK_VERSION) }, "it does not start")?;
    let _ = LIBRARY.set(all);
    Ok(())
}

fn checked(code: i32, what: &str) -> Result<(), String> {
    if code == 0 { Ok(()) } else { Err(format!("{what} ({}, {code})", abi::result_name(code))) }
}

/// What the library says of itself.
unsafe extern "C" fn said(kind: u32, message: *const c_char) {
    static TIMES: AtomicU64 = AtomicU64::new(0);
    if message.is_null() || kind == abi::LOG_INFO {
        return;
    }
    // SAFETY: a whole text for as long as the call takes.
    let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    // (It has more parts than were asked for, and says so of each; and what it does not like it says with every frame.)
    if !text.contains("not requested by the host") && TIMES.fetch_add(1, Relaxed) < 60 {
        tracing::warn!("Streamline says: {}", text.trim_end());
    }
}

/// Makes the graphics queue for the device: through Skodar's proxy when that frame generator is chosen.
pub(crate) fn device_made(device: &ID3D12Device) -> Option<ID3D12CommandQueue> {
    if skodar_mode() {
        skodar::device_made(device)
    } else {
        None
    }
}

/// The device everything is drawn with is made.
pub(crate) fn device(device: &ID3D12Device) {
    if skodar_mode() {
        return;
    }
    let Some(library) = LIBRARY.get() else { return };
    let mode = effective_reflex();
    let started_between = between_now();
    let done = (|| {
        // SAFETY: the library's functions, and a device that lives as long as the program.
        unsafe {
            checked((library.set_device)(device.as_raw()), "it does not take the card")?;
            let find = |feature: u32, name: &CStr| {
                let mut f = std::ptr::null_mut();
                checked((library.function)(feature, name.as_ptr(), &mut f), &format!("there is no {}", name.to_string_lossy()))?;
                if f.is_null() { Err(format!("there is no {}", name.to_string_lossy())) } else { Ok(f) }
            };
            let parts = Parts {
                options: std::mem::transmute::<*mut c_void, abi::SlDlssgSetOptions>(find(abi::FEATURE_DLSS_G, c"slDLSSGSetOptions")?),
                state: std::mem::transmute::<*mut c_void, abi::SlDlssgGetState>(find(abi::FEATURE_DLSS_G, c"slDLSSGGetState")?),
                reflex: std::mem::transmute::<*mut c_void, abi::SlReflexSetOptions>(find(abi::FEATURE_REFLEX, c"slReflexSetOptions")?),
                sleep: std::mem::transmute::<*mut c_void, abi::SlReflexSleep>(find(abi::FEATURE_REFLEX, c"slReflexSleep")?),
                mark: std::mem::transmute::<*mut c_void, abi::SlPclSetMarker>(find(abi::FEATURE_PCL, c"slPCLSetMarker")?),
            };
            if mode != 0 {
                let options = abi::ReflexOptions {
                    base: abi::BaseStructure::new(abi::REFLEX_OPTIONS, 1),
                    mode,
                    frame_limit_us: 0,
                    use_markers_to_optimize: false,
                    virtual_key: 0,
                    id_thread: 0,
                };
                checked((parts.reflex)(&options), "Reflex does not start")?;
            }
            let _ = PARTS.set(parts);
        }
        Ok::<(), String>(())
    })();
    match done {
        Ok(()) => tracing::info!("Streamline: Reflex is there{}; frame generation: {}", if mode == 2 { " with boost" } else { "" }, match started_between {
            0 => "not wanted".to_owned(),
            n => format!("{}x", n + 1),
        }),
        Err(why) => tracing::warn!("Streamline: no Reflex and no frame generation in this run: {why}"),
    }
}

/// The factory and queue for the window's buffers: Skodar's proxy factory and queue when it runs, else the usual factory with the
/// host's queue. The flag says whether the factory is Streamline's proxy.
pub(crate) fn window_factory(usual: &IDXGIFactory2, queue: &ID3D12CommandQueue) -> (IDXGIFactory2, ID3D12CommandQueue, bool) {
    if skodar_mode() {
        if let Some((factory, proxy_queue)) = skodar::swap_chain_factory(usual) {
            return (factory, proxy_queue, true);
        }
        return (usual.clone(), queue.clone(), false);
    }
    (factory(usual).unwrap_or_else(|| usual.clone()), queue.clone(), false)
}

/// The window's swap chain was made: Skodar learns whether it went through the proxy.
pub(crate) fn swap_chain_made(proxied: bool, error: Option<&windows::core::Error>) {
    if skodar_mode() {
        skodar::swap_chain_made(proxied, error);
    }
}

/// The window's buffers are about to be made again.
pub(crate) fn resizing() {
    if skodar_mode() {
        skodar::resizing();
    }
}

/// What makes the window's buffers, so that pictures can be put between those shown. `None`: the usual does.
fn factory(usual: &IDXGIFactory2) -> Option<IDXGIFactory2> {
    // (The proxy is made even when frame generation starts off, so it can be switched on from F10 later.)
    let library = LIBRARY.get()?;
    let mut raw = usual.clone().into_raw();
    // SAFETY: the library puts an object of its own there, which has the count of the one it was given.
    let code = unsafe { (library.upgrade)(&mut raw) };
    // SAFETY: as above.
    let ours = (!raw.is_null()).then(|| unsafe { IDXGIFactory2::from_raw(raw) });
    if code != 0 {
        tracing::warn!("Streamline: no frame generation: it does not take the window ({}, {code})", abi::result_name(code));
        return None;
    }
    ours
}

fn token(n: u64) -> Option<*mut abi::FrameToken> {
    let mut token = std::ptr::null_mut();
    // (It takes 0 for no number.)
    let index = (n as u32).max(1);
    // SAFETY: the library's function, with places that live for the call.
    let code = unsafe { (LIBRARY.get()?.token)(&mut token, &index) };
    (code == 0 && !token.is_null()).then_some(token)
}

/// Frame `n` is at this place of its way.
fn mark(n: u64, place: u32) {
    if skodar_mode() {
        skodar::reflex_marker(n, place);
        return;
    }
    if let (Some(parts), Some(token)) = (PARTS.get(), token(n)) {
        // SAFETY: the library's function and a number of its.
        unsafe { (parts.mark)(place, token) };
    }
}

/// Waits until it is time for the update of frame `n`.
fn sleep(n: u64) {
    if skodar_mode() {
        skodar::reflex_sleep(n);
        return;
    }
    if let (Some(parts), Some(token)) = (PARTS.get(), token(n)) {
        // SAFETY: as above.
        unsafe { (parts.sleep)(token) };
    }
}

/// What frame generation wants to know of a picture.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Scene {
    /// The size it was drawn in.
    pub(crate) drawn: [u32; 2],
    pub(crate) jitter: [f32; 2],
    /// From what the motion texture says to pixels of that size.
    pub(crate) motion_scale: [f32; 2],
    /// The nearest and the farthest that is seen, in either order.
    pub(crate) planes: [f32; 2],
    /// How far one sees from top to bottom, in radians.
    pub(crate) angle: f32,
    pub(crate) depth_inverted: bool,
    pub(crate) motion_jittered: bool,
    /// Nothing of the pictures before is of use.
    pub(crate) reset: bool,
}

type Matrix = [[f32; 4]; 4];
const STILL: Matrix = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

/// From the camera's space to the picture and back, for rows of four; forward is +z. And the farthest, as a number.
fn projection([a, b]: [f32; 2], angle: f32, [width, height]: [u32; 2], inverted: bool) -> Option<(Matrix, Matrix, f32)> {
    const ENDLESS: f64 = 1e30;
    let (near, far) = (f64::from(a.min(b)), f64::from(a.max(b)));
    let aspect = f64::from(width) / f64::from(height.max(1));
    let angle = f64::from(angle);
    if !(near.is_finite() && !far.is_nan() && near > 0.0 && near < far.min(ENDLESS) && angle > 0.01 && angle < 3.1 && aspect > 0.1 && aspect < 10.0) {
        return None;
    }
    let y = 1.0 / (angle * 0.5).tan();
    let x = y / aspect;
    let (p, q) = match (far >= ENDLESS, inverted) {
        (false, false) => (far / (far - near), -near * far / (far - near)),
        (false, true) => (-near / (far - near), near * far / (far - near)),
        (true, false) => (1.0, -near),
        (true, true) => (0.0, near),
    };
    let to = [[x, 0.0, 0.0, 0.0], [0.0, y, 0.0, 0.0], [0.0, 0.0, p, 1.0], [0.0, 0.0, q, 0.0]];
    let from = [[1.0 / x, 0.0, 0.0, 0.0], [0.0, 1.0 / y, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0 / q], [0.0, 0.0, 1.0, -p / q]];
    let short = |m: [[f64; 4]; 4]| m.map(|row| row.map(|v| v as f32));
    Some((short(to), short(from), far.min(ENDLESS) as f32))
}

/// The number of the last frame that was described.
static DESCRIBED: AtomicU64 = AtomicU64::new(0);

/// Says of the frame being drawn how far away everything is and where it moved. The library copies both textures in `list`; they are in the layout
/// `COMMON` before and after it.
pub(crate) fn describe(list: &ID3D12GraphicsCommandList7, depth: &ID3D12Resource, motion: &ID3D12Resource, scene: &Scene) {
    if skodar_mode() {
        if generates() {
            skodar::describe(list, depth, motion, scene);
        }
        return;
    }
    let n = drawn();
    if !generates() || n == 0 {
        return;
    }
    if let Err(why) = tell(n, list, depth, motion, scene) {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::warn!("Streamline: a frame without frame generation: {why}; {scene:?}"));
    }
}

fn tell(n: u64, list: &ID3D12GraphicsCommandList7, depth: &ID3D12Resource, motion: &ID3D12Resource, scene: &Scene) -> Result<(), String> {
    let library = LIBRARY.get().ok_or("it is not there")?;
    let (to_clip, from_clip, far) = projection(scene.planes, scene.angle, scene.drawn, scene.depth_inverted).ok_or("no camera is like this")?;
    let token = token(n).ok_or("there is no number for it")?;
    let missed = DESCRIBED.load(Relaxed) + 1 != n;
    let constants = abi::Constants {
        base: abi::BaseStructure::new(abi::CONSTANTS, 2),
        camera_view_to_clip: to_clip,
        clip_to_camera_view: from_clip,
        clip_to_lens_clip: STILL,
        // (What the camera did is in the motion texture.)
        clip_to_prev_clip: STILL,
        prev_clip_to_clip: STILL,
        jitter_offset: scene.jitter,
        mvec_scale: std::array::from_fn(|i| scene.motion_scale[i] / scene.drawn[i].max(1) as f32),
        camera_pinhole_offset: [0.0; 2],
        camera_pos: [0.0; 3],
        camera_up: [0.0, 1.0, 0.0],
        camera_right: [1.0, 0.0, 0.0],
        camera_fwd: [0.0, 0.0, 1.0],
        camera_near: scene.planes[0].min(scene.planes[1]),
        camera_far: far,
        camera_fov: scene.angle,
        camera_aspect_ratio: scene.drawn[0] as f32 / scene.drawn[1].max(1) as f32,
        motion_vectors_invalid_value: abi::INVALID_FLOAT,
        depth_inverted: abi::boolean(scene.depth_inverted),
        camera_motion_included: abi::TRUE,
        motion_vectors_3d: abi::FALSE,
        reset: abi::boolean(scene.reset || missed),
        orthographic_projection: abi::FALSE,
        motion_vectors_dilated: abi::FALSE,
        motion_vectors_jittered: abi::boolean(scene.motion_jittered),
        min_relative_linear_depth_object_separation: 40.0,
    };
    let state = D3D12_RESOURCE_STATE_COMMON.0 as u32;
    let mut depth = abi::Resource::from_d3d12_texture(depth, state);
    let mut motion = abi::Resource::from_d3d12_texture(motion, state);
    let part = abi::Extent::sized(scene.drawn);
    let tags = [
        abi::ResourceTag::new(&mut depth, abi::BUFFER_DEPTH, abi::ONLY_VALID_NOW, part),
        abi::ResourceTag::new(&mut motion, abi::BUFFER_MOTION_VECTORS, abi::ONLY_VALID_NOW, part),
    ];
    // SAFETY: the library's functions; an open list, textures that live until it has run, and descriptions that live for the calls.
    unsafe {
        checked((library.constants)(&constants, token, &VIEW), "its camera is not taken")?;
        checked((library.tag)(token, &VIEW, tags.as_ptr(), tags.len() as u32, list.as_raw()), "its textures are not taken")?;
    }
    DESCRIBED.store(n, Relaxed);
    numbers::described(n);
    Ok(())
}

/// What frame generation does now, and what came of it since the log heard of it last.
#[derive(Default)]
struct Now {
    on: bool,
    /// Pictures between two the card was last switched to (0 while off).
    between: u32,
    /// Frames in a row that were described.
    row: u32,
    /// The most the card makes between two; 0: nobody asked yet.
    most: u32,
    refused: u32,
    frames: u64,
    shown: u64,
    status: u32,
}

static NOW: Mutex<Option<Now>> = Mutex::new(None);
/// What the last report counted, for tests: frames of the engine's, and pictures shown.
static LAST: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];

/// A present of the window's comes next: its frame's number (0: there is none).
pub(crate) fn before_present(size: [u32; 2], format: DXGI_FORMAT, buffers: u32) -> u64 {
    if skodar_mode() {
        let (n, described) = numbers::presents();
        mark(n, abi::RENDER_SUBMIT_END);
        let count = between_now();
        skodar::present(n, described, size, buffers, count);
        mark(n, abi::PRESENT_START);
        return n;
    }
    let Some(parts) = PARTS.get() else { return 0 };
    let (n, described) = numbers::presents();
    mark(n, abi::RENDER_SUBMIT_END);
    let active = generates();
    let was_on = NOW.lock().unwrap_or_else(PoisonError::into_inner).as_ref().is_some_and(|now| now.on);
    if active || was_on {
        let mut now = NOW.lock().unwrap_or_else(PoisonError::into_inner);
        now.get_or_insert_default().turn(parts, described, size, format, buffers);
    }
    mark(n, abi::PRESENT_START);
    n
}

/// It is over.
pub(crate) fn after_present(n: u64) {
    if skodar_mode() {
        if n != 0 {
            skodar::presented();
            mark(n, abi::PRESENT_END);
        }
        return;
    }
    let Some(parts) = PARTS.get() else { return };
    if n == 0 {
        return;
    }
    mark(n, abi::PRESENT_END);
    if generates() {
        let mut now = NOW.lock().unwrap_or_else(PoisonError::into_inner);
        now.get_or_insert_default().count(parts);
    }
}

impl Now {
    fn options(&self, on: bool, between: u32, [width, height]: [u32; 2], format: DXGI_FORMAT, buffers: u32) -> abi::DlssgOptions {
        let mut o = abi::DlssgOptions::new(if on { abi::DLSSG_ON } else { abi::DLSSG_OFF });
        o.num_frames_to_generate = between.max(1);
        // (Menus come and go; its memory stays.)
        o.flags = abi::DLSSG_RETAIN_RESOURCES_WHEN_OFF;
        o.num_back_buffers = buffers;
        (o.color_width, o.color_height, o.color_buffer_format) = (width, height, format.0 as u32);
        o
    }

    /// On as long as frames are described, but for the first few, and off at once without.
    fn turn(&mut self, parts: &Parts, described: bool, size: [u32; 2], format: DXGI_FORMAT, buffers: u32) {
        const ENOUGH: u32 = 4;
        const TRIES: u32 = 3;
        self.row = if described { self.row + 1 } else { 0 };
        let wanted = between_now();
        let on = wanted > 0 && self.row >= ENOUGH && self.refused < TRIES;
        if on == self.on && (!on || (self.most > 0 && wanted.min(self.most) == self.between)) {
            return;
        }
        if on && self.most == 0 {
            let mut state = abi::DlssgState::default();
            // SAFETY: the library's function, with places that live for the call.
            let code = unsafe { (parts.state)(&VIEW, &mut state, &self.options(true, wanted, size, format, buffers)) };
            self.most = if code == 0 { state.num_frames_to_generate_max.max(1) } else { 1 };
            tracing::info!(
                "Streamline: this card makes up to {} pictures between two; about {} MiB of its memory",
                self.most,
                state.estimated_vram_usage_in_bytes >> 20
            );
        }
        let between = wanted.min(self.most.max(1));
        // SAFETY: as above.
        let code = unsafe { (parts.options)(&VIEW, &self.options(on, between, size, format, buffers)) };
        // (The one is only a warning: it is close to the end of the card's memory.)
        if code == 0 || code == abi::RESULT_WARN_OUT_OF_VRAM {
            self.on = on;
            self.between = if on { between } else { 0 };
            tracing::info!("Streamline: frame generation is {}", if on { format!("on, {}x", between + 1) } else { "off".into() });
        } else {
            self.refused += 1;
            tracing::warn!("Streamline: frame generation is not switched {} ({}, {code})", if on { "on" } else { "off" }, abi::result_name(code));
        }
    }

    fn count(&mut self, parts: &Parts) {
        const EVERY: u64 = 600;
        if !self.on {
            return;
        }
        let mut state = abi::DlssgState::default();
        // SAFETY: the library's function; without options it says what was shown since it was asked last.
        if unsafe { (parts.state)(&VIEW, &mut state, std::ptr::null()) } != 0 {
            return;
        }
        self.frames += 1;
        self.shown += u64::from(state.num_frames_actually_presented);
        if state.status != self.status {
            self.status = state.status;
            tracing::warn!("Streamline: frame generation says {}", abi::dlssg_status_text(state.status));
        }
        LAST[0].store(self.frames as u32, Relaxed);
        LAST[1].store(self.shown as u32, Relaxed);
        if self.frames == EVERY / 5 || self.frames.is_multiple_of(EVERY) {
            tracing::info!("Streamline: {} pictures shown for the last {} frames ({:.2} for each)", self.shown, self.frames, self.shown as f64 / self.frames as f64);
            if self.frames.is_multiple_of(EVERY) {
                (self.frames, self.shown) = (0, 0);
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// For a test with a card: everything as in a game that wants `between` pictures.
    pub(crate) fn begin_for_test(program: &Path, between: u32) {
        begin(program, Wish { reflex: 1, between, skodar: false });
    }

    /// Frames of the engine's and pictures shown, since the last report.
    pub(crate) fn seen() -> [u32; 2] {
        LAST.each_ref().map(|n| n.load(Relaxed))
    }

    #[test]
    fn the_player_is_understood() {
        let wish = |r, g| {
            let w = Wish::of(r, g);
            (w.reflex, w.between)
        };
        assert_eq!(wish(None, None), (0, 0));
        assert_eq!(wish(Some("on"), None), (1, 0));
        assert_eq!(wish(Some(" BOOST "), Some("2x")), (2, 1));
        assert_eq!(wish(Some("off"), Some("4x")), (1, 3), "there is none without Reflex");
        assert_eq!(wish(Some("off"), Some("off")), (0, 0));
        assert_eq!(wish(None, Some("9x")), (0, 0));
    }

    #[test]
    fn a_camera_goes_to_the_picture_and_back() {
        let times = |a: Matrix, b: Matrix| -> [[f64; 4]; 4] {
            std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|k| f64::from(a[r][k]) * f64::from(b[k][c])).sum()))
        };
        for (planes, inverted) in [([0.15, 7000.0], true), ([7000.0, 0.15], true), ([0.2, f32::INFINITY], true), ([0.2, 900.0], false), ([0.2, f32::MAX], false)] {
            let (to, from, far) = projection(planes, 0.9, [2560, 1440], inverted).unwrap();
            assert!(far.is_finite());
            for (r, row) in times(to, from).iter().enumerate() {
                for (c, v) in row.iter().enumerate() {
                    assert!((v - f64::from(u8::from(r == c))).abs() < 1e-4, "{planes:?} {inverted}: {row:?}");
                }
            }
            // What is nearest has the depth 1 if that is the other way round, else 0.
            let near = planes[0].min(planes[1]);
            assert!((to[2][2] + to[3][2] / near - f32::from(u8::from(inverted))).abs() < 1e-3);
        }
        for (planes, angle) in [([0.0, 10.0], 1.0), ([f32::NAN, 10.0], 1.0), ([0.1, 10.0], 0.0), ([0.1, 10.0], f32::NAN), ([5.0, 5.0], 1.0)] {
            assert!(projection(planes, angle, [16, 9], true).is_none(), "{planes:?} {angle}");
        }
    }
}
