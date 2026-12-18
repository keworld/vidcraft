//! mpv OpenGL render-context lifecycle (Phase 3, offscreen target).
//!
//! The context is created from the mpv handle with
//! `MPV_RENDER_API_TYPE_OPENGL`. mpv renders into an offscreen framebuffer
//! texture that the paint callback then blits into the callback's viewport of
//! the window framebuffer: mpv sets the GL viewport to the full FBO itself, so
//! rendering straight into the default framebuffer would always cover the
//! bottom-left corner (over the control panel). All mpv_render_* calls happen
//! on the UI (GL) thread; the update callback only sets an atomic flag.

use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use glow::HasContext as _;

use crate::player::mpv::{self, mpv_opengl_fbo, mpv_render_param};
use crate::player::types::{Status, StatusCode};

/// `MPV_RENDER_API_TYPE_OPENGL` value (render.h).
pub const RENDER_API_TYPE: &CStr = c"opengl";

type ProcAddress = Arc<dyn Fn(&CStr) -> *const c_void + Send + Sync>;

extern "C" fn get_proc_address_cb(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    if ctx.is_null() || name.is_null() {
        return std::ptr::null_mut();
    }
    let loader = unsafe { &*(ctx as *const ProcAddress) };
    let name = unsafe { CStr::from_ptr(name) };
    loader(name) as *mut c_void
}

extern "C" fn update_callback(data: *mut c_void) {
    if data.is_null() {
        return;
    }
    let flag = unsafe { &*(data as *const AtomicBool) };
    flag.store(true, Ordering::SeqCst);
    // A new video frame is ready: wake the UI instead of waiting for a timer.
    crate::player::event_loop::request_repaint();
}

/// Build the parameter array for `mpv_render_context_create`.
pub fn create_params(
    api_type: *const c_char,
    init_params: *mut c_void,
) -> [mpv_render_param; 3] {
    [
        mpv_render_param {
            // render.h: API_TYPE's data is the string itself (`char *`),
            // not a pointer to it.
            param_type: mpv::MPV_RENDER_PARAM_API_TYPE,
            data: api_type as *mut c_char as *mut c_void,
        },
        mpv_render_param {
            param_type: mpv::MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
            data: init_params,
        },
        // render.h: the array must be terminated by type == 0.
        mpv_render_param {
            param_type: 0,
            data: std::ptr::null_mut(),
        },
    ]
}

/// Build the parameter array for rendering into a framebuffer.
pub fn render_params(fbo: &mpv_opengl_fbo, flip_y: &i32) -> [mpv_render_param; 3] {
    [
        mpv_render_param {
            param_type: mpv::MPV_RENDER_PARAM_OPENGL_FBO,
            data: fbo as *const mpv_opengl_fbo as *mut c_void,
        },
        mpv_render_param {
            param_type: mpv::MPV_RENDER_PARAM_FLIP_Y,
            data: flip_y as *const i32 as *mut c_void,
        },
        mpv_render_param {
            param_type: 0,
            data: std::ptr::null_mut(),
        },
    ]
}

/// Offscreen render target shared between the Renderer and its handles.
#[derive(Clone, Copy, Debug)]
struct Offscreen {
    fbo: glow::Framebuffer,
    texture: glow::Texture,
    /// Allocation size of the texture; the rendered area (w x h) may be
    /// smaller during a resize.
    allocated: (i32, i32),
    /// Size mpv last rendered at: the blit source while it lags a resize.
    rendered: (i32, i32),
}

/// Rendering is only needed for a new mpv frame or a new target size;
/// repainting the same frame costs ~26 ms on this GPU for nothing.
fn needs_render(has_frame: bool, rendered: (i32, i32), requested: (i32, i32)) -> bool {
    has_frame || rendered != requested
}

/// One 1:1 blit: source rect in the offscreen FBO, destination in the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Blit {
    source: (i32, i32, i32, i32),
    destination: (i32, i32, i32, i32),
}

/// Show the last rendered frame centered, at 1:1, inside `viewport`, cropping
/// when it does not fit. 1:1 keeps the aspect exact: no stretching.
fn blit_rect(rendered: (i32, i32), viewport: (i32, i32, i32, i32)) -> Option<Blit> {
    let (rendered_width, rendered_height) = rendered;
    let (x, y, width, height) = viewport;
    if rendered_width <= 0 || rendered_height <= 0 || width <= 0 || height <= 0 {
        return None;
    }
    let left = x + (width - rendered_width) / 2;
    let top = y + (height - rendered_height) / 2;
    // Clip the centered frame to the viewport (it can be larger).
    let clip_left = left.max(x);
    let clip_right = (left + rendered_width).min(x + width);
    let clip_bottom = top.max(y);
    let clip_top = (top + rendered_height).min(y + height);
    if clip_left >= clip_right || clip_bottom >= clip_top {
        return None;
    }
    // The FBO is stored bottom-up: dst y maps to src y mirrored.
    let src_x0 = clip_left - left;
    let src_x1 = clip_right - left;
    let src_y0 = rendered_height - (clip_bottom - top);
    let src_y1 = rendered_height - (clip_top - top);
    Some(Blit {
        source: (src_x0, src_y0, src_x1, src_y1),
        destination: (clip_left, clip_bottom, clip_right, clip_top),
    })
}

/// Allocation granularity: a resize drag changes the video area every frame,
/// and recreating the texture/framebuffer each time was a visible hitch.
const OFFSCREEN_STEP: i32 = 256;

/// Texture size for a requested render size, rounded up to whole steps.
fn allocation_for(width: i32, height: i32) -> (i32, i32) {
    let round = |value: i32| {
        ((value.max(1) + OFFSCREEN_STEP - 1) / OFFSCREEN_STEP) * OFFSCREEN_STEP
    };
    (round(width), round(height))
}

/// mpv_render_context wrapper.
pub struct Renderer {
    ctx: *mut c_void,
    update_pending: Arc<AtomicBool>,
    offscreen: Arc<Mutex<Option<Offscreen>>>,
}

/// Cloneable, Send+Sync handle for use inside an egui PaintCallback.
#[derive(Clone)]
pub struct RenderHandle {
    ctx_addr: usize,
    offscreen: Arc<Mutex<Option<Offscreen>>>,
}

impl RenderHandle {
    /// Render the current mpv frame into the window framebuffer viewport
    /// (x, y, w, h), with a bottom-left origin.
    /// `freeze` is set while the user drags a panel edge: the video area
    /// changes every frame and re-rendering it would make the drag jump. The
    /// last frame is blitted 1:1 (centered, cropped, never stretched) until
    /// the drag ends.
    pub fn render(
        &self,
        gl: &glow::Context,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        freeze: bool,
    ) -> Result<(), Status> {
        if w <= 0 || h <= 0 {
            return Ok(());
        }
        let mut slot = self
            .offscreen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let offscreen = ensure_offscreen(gl, &mut slot, w, h)?;
        if freeze {
            if let Some(blit) = blit_rect(offscreen.rendered, (x, y, w, h)) {
                unsafe {
                    // Same binding as the normal path: read the mpv frame,
                    // draw to the window. Without it the blit reads the
                    // window itself and smears the UI around.
                    gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(offscreen.fbo));
                    gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
                    gl.blit_framebuffer(
                        blit.source.0,
                        blit.source.1,
                        blit.source.2,
                        blit.source.3,
                        blit.destination.0,
                        blit.destination.1,
                        blit.destination.2,
                        blit.destination.3,
                        glow::COLOR_BUFFER_BIT,
                        glow::NEAREST,
                    );
                    gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                }
                return Ok(());
            }
        }
        let pending_frame = unsafe {
            mpv::mpv_render_context_update(self.ctx_addr as *mut c_void)
                & mpv::MPV_RENDER_UPDATE_FRAME
                != 0
        };
        if needs_render(pending_frame, offscreen.rendered, (w, h)) {
            render_context(self.ctx_addr as *mut c_void, offscreen.fbo, w, h)?;
            if let Some(stored) = slot.as_mut() {
                stored.rendered = (w, h);
            }
        }
        unsafe {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(offscreen.fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
            // The mpv FBO is stored bottom-up relative to the window, so the
            // blit flips it while copying (video and OSD together).
            gl.blit_framebuffer(
                0,
                h,
                w,
                0,
                x,
                y,
                x + w,
                y + h,
                glow::COLOR_BUFFER_BIT,
                glow::NEAREST,
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        Ok(())
    }
}

/// Create (or reuse) the offscreen framebuffer for a w x h video area.
fn ensure_offscreen(
    gl: &glow::Context,
    slot: &mut Option<Offscreen>,
    width: i32,
    height: i32,
) -> Result<Offscreen, Status> {
    if let Some(existing) = slot {
        // Reuse while the requested area still fits: resizing only recreates
        // the GL objects when a new step is crossed.
        if existing.allocated.0 >= width && existing.allocated.1 >= height {
            return Ok(*existing);
        }
        unsafe {
            gl.delete_framebuffer(existing.fbo);
            gl.delete_texture(existing.texture);
        }
        *slot = None;
    }
    let init_error = |message: String| Status::error(StatusCode::Init, message);
    let (allocated_width, allocated_height) = allocation_for(width, height);
    unsafe {
        let texture = gl
            .create_texture()
            .map_err(|error| init_error(format!("creating video texture failed: {error}")))?;
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            allocated_width,
            allocated_height,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);

        let fbo = gl
            .create_framebuffer()
            .map_err(|error| init_error(format!("creating video framebuffer failed: {error}")))?;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        let complete = gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        gl.bind_texture(glow::TEXTURE_2D, None);
        if !complete {
            gl.delete_framebuffer(fbo);
            gl.delete_texture(texture);
            return Err(init_error("video framebuffer is incomplete".to_string()));
        }
        let offscreen = Offscreen {
            fbo,
            texture,
            allocated: (allocated_width, allocated_height),
            // Nothing rendered into it yet.
            rendered: (0, 0),
        };
        *slot = Some(offscreen);
        Ok(offscreen)
    }
}

fn render_context(
    ctx: *mut c_void,
    fbo: glow::Framebuffer,
    width: i32,
    height: i32,
) -> Result<(), Status> {
    if ctx.is_null() {
        return Err(Status::error(StatusCode::Init, "render context is null"));
    }
    let fbo = mpv_opengl_fbo {
        fbo: fbo.0.get() as i32,
        w: width,
        h: height,
    };
    let flip_y: i32 = 0;
    let mut params = render_params(&fbo, &flip_y);
    let result = unsafe { mpv::mpv_render_context_render(ctx, params.as_mut_ptr() as *mut c_void) };
    if result < 0 {
        return Err(Status::error(
            StatusCode::Internal,
            format!("mpv_render_context_render failed: {result}"),
        ));
    }
    Ok(())
}

impl Renderer {
    /// Cloneable handle for the paint callback (the Renderer owns the context).
    pub fn handle(&self) -> RenderHandle {
        RenderHandle {
            ctx_addr: self.ctx as usize,
            offscreen: Arc::clone(&self.offscreen),
        }
    }

    /// Create a render context. Requires a current OpenGL context on this
    /// thread. `get_proc_address` comes from eframe's CreationContext.
    pub fn new(handle: *mut c_void, get_proc_address: ProcAddress) -> Result<Self, Status> {
        let loader_ctx: *mut c_void = &get_proc_address as *const ProcAddress as *mut c_void;
        let mut init_params = InitParams {
            get_proc_address: Some(get_proc_address_cb),
            get_proc_address_ctx: loader_ctx,
        };
        let api_type = RENDER_API_TYPE.as_ptr();
        let mut params = create_params(api_type, &mut init_params as *mut InitParams as *mut c_void);
        let mut ctx: *mut c_void = std::ptr::null_mut();
        let result = unsafe {
            mpv::mpv_render_context_create(
                &mut ctx as *mut *mut c_void,
                handle,
                params.as_mut_ptr() as *mut c_void,
            )
        };
        if result < 0 || ctx.is_null() {
            return Err(Status::error(
                StatusCode::Init,
                format!("mpv_render_context_create failed: {result}"),
            ));
        }
        let update_pending = Arc::new(AtomicBool::new(false));
        unsafe {
            mpv::mpv_render_context_set_update_callback(
                ctx,
                Some(update_callback),
                Arc::as_ptr(&update_pending) as *mut c_void,
            );
        }
        Ok(Self {
            ctx,
            update_pending,
            offscreen: Arc::new(Mutex::new(None)),
        })
    }

    /// Consume the update flag set by the mpv render callback.
    pub fn take_update(&self) -> bool {
        self.update_pending.swap(false, Ordering::SeqCst)
    }

    pub fn raw_context(&self) -> *mut c_void {
        self.ctx
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // render.h: free the render context before the GL context dies. The
        // offscreen texture/framebuffer are left to process teardown because
        // the GL context may already be gone here.
        if !self.ctx.is_null() {
            unsafe { mpv::mpv_render_context_free(self.ctx) };
        }
    }
}

/// Mirrors mpv_opengl_init_params (render_gl.h).
#[repr(C)]
struct InitParams {
    get_proc_address: Option<extern "C" fn(*mut c_void, *const c_char) -> *mut c_void>,
    get_proc_address_ctx: *mut c_void,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_api_type_is_opengl() {
        assert_eq!(RENDER_API_TYPE.to_str().unwrap(), "opengl");
    }

    #[test]
    fn create_params_shape() {
        let api = RENDER_API_TYPE.as_ptr();
        let params = create_params(api, std::ptr::null_mut());
        assert_eq!(params[0].param_type, mpv::MPV_RENDER_PARAM_API_TYPE);
        assert_eq!(
            params[0].data,
            api as *mut c_char as *mut c_void,
            "API_TYPE must point at the string itself"
        );
        assert_eq!(
            params[1].param_type,
            mpv::MPV_RENDER_PARAM_OPENGL_INIT_PARAMS
        );
        assert_eq!(params[2].param_type, 0, "array must be NULL-terminated");
    }

    #[test]
    fn frozen_blits_are_centered_and_cropped_never_stretched() {
        let blit = |rendered, viewport| blit_rect(rendered, viewport).map(|b| (b.source, b.destination));
        // Same size: exact copy, flipped.
        assert_eq!(
            blit((900, 555), (0, 0, 900, 555)),
            Some(((0, 555, 900, 0), (0, 0, 900, 555)))
        );
        // Wider viewport: centered horizontally, still 1:1.
        assert_eq!(
            blit((900, 555), (0, 0, 1000, 555)),
            Some(((0, 555, 900, 0), (50, 0, 950, 555)))
        );
        // Narrower viewport: cropped equally on both sides, not scaled.
        assert_eq!(
            blit((900, 555), (0, 0, 800, 555)),
            Some(((50, 555, 850, 0), (0, 0, 800, 555)))
        );
        // Offset viewport (the video area is not at the window origin).
        assert_eq!(
            blit((100, 50), (10, 20, 200, 100)),
            Some(((0, 50, 100, 0), (60, 45, 160, 95)))
        );
        // Nothing rendered yet.
        assert_eq!(blit((0, 0), (0, 0, 800, 600)), None);
    }

    #[test]
    fn redundant_video_renders_are_skipped() {
        // A new frame always renders.
        assert!(needs_render(true, (900, 555), (900, 555)));
        // A resize renders once at the new size (keeps the aspect correct).
        assert!(needs_render(false, (900, 555), (910, 555)));
        // Repainting the same frame at the same size does not.
        assert!(!needs_render(false, (900, 555), (900, 555)));
        // Nothing rendered yet.
        assert!(needs_render(false, (0, 0), (900, 555)));
    }

    #[test]
    fn offscreen_allocations_are_stepped() {
        // Rounded up to whole steps, so a resize drag reuses the texture.
        assert_eq!(allocation_for(900, 555), (1024, 768));
        assert_eq!(allocation_for(1024, 768), (1024, 768));
        assert_eq!(allocation_for(1025, 768), (1280, 768));
        assert_eq!(allocation_for(0, 0), (256, 256));
    }

    #[test]
    fn render_params_use_the_given_fbo_and_flip_y() {
        let fbo = mpv_opengl_fbo {
            fbo: 7,
            w: 1280,
            h: 720,
        };
        let flip: i32 = 1;
        let params = render_params(&fbo, &flip);
        assert_eq!(params[0].param_type, mpv::MPV_RENDER_PARAM_OPENGL_FBO);
        assert_eq!(params[1].param_type, mpv::MPV_RENDER_PARAM_FLIP_Y);
        assert_eq!(params[2].param_type, 0, "array must be NULL-terminated");
        unsafe {
            assert_eq!((*(params[0].data as *const mpv_opengl_fbo)).fbo, 7);
            assert_eq!(
                *(params[1].data as *const i32),
                1,
                "FLIP_Y must be 1 for an OpenGL framebuffer"
            );
        }
    }

    #[test]
    fn update_callback_sets_flag() {
        let flag = AtomicBool::new(false);
        update_callback(&flag as *const AtomicBool as *mut c_void);
        assert!(flag.load(Ordering::SeqCst));
    }
}
