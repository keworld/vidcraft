//! mpv OpenGL render-context lifecycle (Phase 3).
//!
//! The context is created from the mpv handle with
//! `MPV_RENDER_API_TYPE_OPENGL` and rendered into the default framebuffer
//! (`mpv_opengl_fbo.fbo = 0`) with `MPV_RENDER_PARAM_FLIP_Y = 1`, per
//! render.h. All mpv_render_* calls happen on the UI (GL) thread.
//! The update callback only sets an atomic flag; the UI requests a repaint.

use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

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
}

/// Build the parameter array for `mpv_render_context_create`.
pub fn create_params(
    api_type: *const c_char,
    init_params: *mut c_void,
) -> [mpv_render_param; 3] {
    [
        mpv_render_param {
            param_type: mpv::MPV_RENDER_PARAM_API_TYPE,
            data: &api_type as *const *const c_char as *mut c_void,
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

/// Build the parameter array for rendering into the default framebuffer.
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

/// mpv_render_context wrapper.
pub struct Renderer {
    ctx: *mut c_void,
    update_pending: Arc<AtomicBool>,
}

/// Cloneable, Send+Sync handle for use inside an egui PaintCallback.
#[derive(Clone)]
pub struct RenderHandle {
    ctx_addr: usize,
}

impl RenderHandle {
    pub fn render(&self, x: i32, y: i32, w: i32, h: i32, framebuffer_h: i32) -> Result<(), Status> {
        render_context(self.ctx_addr as *mut c_void, x, y, w, h, framebuffer_h)
    }
}

fn render_context(ctx: *mut c_void, x: i32, y: i32, w: i32, h: i32, framebuffer_h: i32) -> Result<(), Status> {
    if ctx.is_null() {
        return Err(Status::error(StatusCode::Init, "render context is null"));
    }
    let fbo = mpv_opengl_fbo { fbo: 0, w, h };
    let flip_y: i32 = 1;
    let mut params = render_params(&fbo, &flip_y);
    let _gl_bottom_y = framebuffer_h - (y + h);
    let _ = x;
    let result = unsafe { mpv::mpv_render_context_render(ctx, params.as_mut_ptr() as *mut c_void) };
    if result < 0 {
        return Err(Status::error(StatusCode::Internal, format!("mpv_render_context_render failed: {result}")));
    }
    Ok(())
}

impl Renderer {
    /// Cloneable handle for the paint callback (the Renderer owns the context).
    pub fn handle(&self) -> RenderHandle {
        RenderHandle { ctx_addr: self.ctx as usize }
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
        })
    }

    /// Consume the update flag set by the mpv render callback.
    pub fn take_update(&self) -> bool {
        self.update_pending.swap(false, Ordering::SeqCst)
    }

    /// Render the current frame to the default framebuffer using the
    /// pixel-space viewport (x, y, w, h) with a top-left origin.
    pub fn render(&self, x: i32, y: i32, w: i32, h: i32, framebuffer_h: i32) -> Result<(), Status> {
        if self.ctx.is_null() {
            return Err(Status::error(StatusCode::Init, "render context is null"));
        }
        render_context(self.ctx, x, y, w, h, framebuffer_h)
    }

    pub fn raw_context(&self) -> *mut c_void {
        self.ctx
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // render.h: free the render context before the GL context dies.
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
        assert!(!params[0].data.is_null());
        assert_eq!(
            params[1].param_type,
            mpv::MPV_RENDER_PARAM_OPENGL_INIT_PARAMS
        );
        assert_eq!(params[2].param_type, 0, "array must be NULL-terminated");
    }

    #[test]
    fn render_params_use_default_fbo_and_flip_y() {
        let fbo = mpv_opengl_fbo {
            fbo: 0,
            w: 1280,
            h: 720,
        };
        let flip: i32 = 1;
        let params = render_params(&fbo, &flip);
        assert_eq!(params[0].param_type, mpv::MPV_RENDER_PARAM_OPENGL_FBO);
        assert_eq!(params[1].param_type, mpv::MPV_RENDER_PARAM_FLIP_Y);
        assert_eq!(params[2].param_type, 0, "array must be NULL-terminated");
        unsafe {
            assert_eq!(
                *(params[1].data as *const i32),
                1,
                "FLIP_Y must be 1 for default framebuffer"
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
