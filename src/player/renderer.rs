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
use crate::player::types::{Status};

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
///
/// `block_for_target_time` is 0: `mpv_render_context_render` otherwise waits
/// (up to `video-timing-offset`, 26 ms measured here) for the frame's display
/// time, which stalls the whole UI on every repaint. The A/V sync is kept by
/// setting `video-timing-offset=0` instead (render.h's own recommendation).
pub fn render_params(
    fbo: &mpv_opengl_fbo,
    flip_y: &i32,
    block_for_target_time: &i32,
) -> [mpv_render_param; 4] {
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
            param_type: mpv::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
            data: block_for_target_time as *const i32 as *mut c_void,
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
///
/// A target that was never rendered into is NOT a reason to render: mpv has
/// no frame to draw yet, so the call would leave the undefined texture
/// content in place, and the caller has nothing valid to show either way.
fn needs_render(has_frame: bool, rendered: (i32, i32), requested: (i32, i32)) -> bool {
    has_frame || (rendered.0 > 0 && rendered.1 > 0 && rendered != requested)
}

/// One blit: source rect in the offscreen FBO, destination in the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Blit {
    source: (i32, i32, i32, i32),
    destination: (i32, i32, i32, i32),
}

/// Blit that shows a `rendered` frame inside `viewport` without distortion.
/// At equal sizes it is the exact flip blit. While resizing, `margins`
/// (top, bottom, left, right: mpv's picture rect inside the FBO) maps the
/// picture to where it would be at the new size - so it keeps scaling
/// continuously in both directions instead of being locked to the old
/// frame's letterbox. Without margins the whole frame is fitted uniformly.
fn resize_blit(
    rendered: (i32, i32),
    viewport: (i32, i32, i32, i32),
    margins: Option<(i32, i32, i32, i32)>,
) -> Blit {
    let (rendered_width, rendered_height) = rendered;
    let (x, y, width, height) = viewport;
    let Some((margin_top, margin_bottom, margin_left, margin_right)) = margins
        .filter(|_| (rendered_width, rendered_height) != (width, height))
    else {
        // Exact size, or no picture info: uniformly fit the whole frame.
        let scale = (width as f32 / rendered_width as f32)
            .min(height as f32 / rendered_height as f32);
        let destination_width = (rendered_width as f32 * scale).round() as i32;
        let destination_height = (rendered_height as f32 * scale).round() as i32;
        let left = x + (width - destination_width) / 2;
        let top = y + (height - destination_height) / 2;
        return Blit {
            // FBO is bottom-up: flip while copying.
            source: (0, rendered_height, rendered_width, 0),
            destination: (
                left,
                top,
                left + destination_width,
                top + destination_height,
            ),
        };
    };
    let picture_width = (rendered_width - margin_left - margin_right).max(1);
    let picture_height = (rendered_height - margin_top - margin_bottom).max(1);
    let scale = (width as f32 / picture_width as f32)
        .min(height as f32 / picture_height as f32);
    let destination_width = (picture_width as f32 * scale).round() as i32;
    let destination_height = (picture_height as f32 * scale).round() as i32;
    let left = x + (width - destination_width) / 2;
    let top = y + (height - destination_height) / 2;
    Blit {
        // Picture rect, flipped: GL y of the top edge is rh - margin_top.
        source: (
            margin_left,
            rendered_height - margin_top,
            rendered_width - margin_right,
            margin_bottom,
        ),
        destination: (
            left,
            top,
            left + destination_width,
            top + destination_height,
        ),
    }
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
    /// Set by the paint callback when it drew a real mpv frame; consumed by
    /// the autoplay gate so playback starts only once the picture is shown.
    frames_shown: Arc<AtomicBool>,
    offscreen: Arc<Mutex<Option<Offscreen>>>,
}

/// Destination of the video inside the window framebuffer, in physical
/// pixels with a bottom-left origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Set while the video surface is being resized (window, playlist separator,
/// native/viewport): mpv keeps its render size and the frame is scaled into
/// the new area. `margins` is mpv's picture rect
/// (top, bottom, left, right) inside the FBO, when known.
#[derive(Debug, Clone, Copy)]
pub struct Resize {
    pub margins: Option<(i32, i32, i32, i32)>,
}

/// Cloneable, Send+Sync handle for use inside an egui PaintCallback.
#[derive(Clone)]
pub struct RenderHandle {
    ctx_addr: usize,
    frames_shown: Arc<AtomicBool>,
    offscreen: Arc<Mutex<Option<Offscreen>>>,
}

impl RenderHandle {
    /// Render the current mpv frame into the window framebuffer viewport
    /// (x, y, w, h), with a bottom-left origin.
    ///
    /// `resizing` is set while the video surface is being resized (window,
    /// playlist separator, native/viewport; see `app::video::ResizeTracker`).
    /// mpv reconfigures its video output on every size change (measured
    /// 64-140 ms stalls), so while resizing it keeps rendering at its current
    /// size and the result is blitted with a uniform scale into the new
    /// viewport (aspect preserved, slightly soft). The exact size is restored
    /// once the tracker reports the size has settled.
    pub fn render(
        &self,
        gl: &glow::Context,
        target: VideoRect,
        resize: Option<Resize>,
    ) -> Result<(), Status> {
        let VideoRect { x, y, width: w, height: h } = target;
        if w <= 0 || h <= 0 {
            return Ok(());
        }
        let resizing = resize.is_some();
        let margins = resize.and_then(|resize| resize.margins);
        let mut slot = self
            .offscreen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Keep mpv's render size stable during a drag (its last valid one).
        let render_size = if resizing {
            match slot.as_ref().map(|offscreen| offscreen.rendered) {
                Some(rendered) if rendered.0 > 0 && rendered.1 > 0 => rendered,
                _ => (w, h),
            }
        } else {
            (w, h)
        };
        let offscreen = ensure_offscreen(gl, &mut slot, render_size.0, render_size.1)?;
        let pending_frame = unsafe {
            mpv::mpv_render_context_update(self.ctx_addr as *mut c_void)
                & mpv::MPV_RENDER_UPDATE_FRAME
                != 0
        };
        if needs_render(pending_frame, offscreen.rendered, render_size) {
            render_context(
                self.ctx_addr as *mut c_void,
                offscreen.fbo,
                render_size.0,
                render_size.1,
            )?;
            if let Some(stored) = slot.as_mut() {
                stored.rendered = render_size;
            }
            if pending_frame {
                // The picture exists now: the autoplay gate may start
                // playback on the next pass.
                self.frames_shown.store(true, Ordering::SeqCst);
            }
        }
        // Never present a target mpv has not drawn into: its texture starts
        // undefined and a blit would show that garbage. The caller already
        // painted the background behind the video surface.
        let rendered = slot.as_ref().map(|offscreen| offscreen.rendered).unwrap_or((0, 0));
        if rendered.0 <= 0 || rendered.1 <= 0 {
            return Ok(());
        }
        let blit = resize_blit(rendered, (x, y, w, h), margins);
        unsafe {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(offscreen.fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
            // The mpv FBO is stored bottom-up relative to the window, so the
            // blit flips it while copying (video and OSD together).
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
                glow::LINEAR,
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
    let init_error = |message: String| Status::error(message);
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
        if complete {
            // The texture storage is undefined until something draws into
            // it; start from black so no garbage can ever be presented.
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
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
        return Err(Status::error("render context is null"));
    }
    let fbo = mpv_opengl_fbo {
        fbo: fbo.0.get() as i32,
        w: width,
        h: height,
    };
    let flip_y: i32 = 0;
    let block_for_target_time: i32 = 0;
    let mut params = render_params(&fbo, &flip_y, &block_for_target_time);
    let result = unsafe { mpv::mpv_render_context_render(ctx, params.as_mut_ptr() as *mut c_void) };
    if result < 0 {
        return Err(Status::error(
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
            frames_shown: Arc::clone(&self.frames_shown),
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
            frames_shown: Arc::new(AtomicBool::new(false)),
            offscreen: Arc::new(Mutex::new(None)),
        })
    }

    /// Consume the update flag set by the mpv render callback.
    pub fn take_update(&self) -> bool {
        self.update_pending.swap(false, Ordering::SeqCst)
    }

    /// Whether mpv has a frame (or redraw) waiting to be rendered.
    ///
    /// The update callback alone does not mean a frame is ready: it also
    /// fires when the video display configuration changes, and once
    /// immediately when it is registered (render.h). Only
    /// `MPV_RENDER_UPDATE_FRAME` from `mpv_render_context_update` does.
    pub fn has_pending_frame(&self) -> bool {
        if self.ctx.is_null() {
            return false;
        }
        let flags = unsafe { mpv::mpv_render_context_update(self.ctx) };
        flags & mpv::MPV_RENDER_UPDATE_FRAME != 0
    }

    /// Consume the "a real mpv frame was painted" latch.
    pub fn take_rendered_frame(&self) -> bool {
        self.frames_shown.swap(false, Ordering::SeqCst)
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
#[path = "../tests/player/renderer.rs"]
mod tests;
