//! Tests for `src/player/renderer`.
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
        params[0].data, api as *mut c_char as *mut c_void,
        "API_TYPE must point at the string itself"
    );
    assert_eq!(
        params[1].param_type,
        mpv::MPV_RENDER_PARAM_OPENGL_INIT_PARAMS
    );
    assert_eq!(params[2].param_type, 0, "array must be NULL-terminated");
}

#[test]
fn resize_blits_map_the_picture_into_the_new_area() {
    // Exact size: the plain flip blit (margins are irrelevant).
    assert_eq!(
        resize_blit((900, 555), (10, 20, 900, 555), Some((24, 25, 0, 0))),
        Blit {
            source: (0, 555, 900, 0),
            destination: (10, 20, 910, 575),
        }
    );
    // 16:9 picture (640x360) inside a 640x480 FBO, wider viewport.
    let margins = Some((60, 60, 0, 0));
    let blit = resize_blit((640, 480), (0, 0, 800, 480), margins);
    assert_eq!(blit.source, (0, 420, 640, 60));
    assert_eq!(blit.destination, (0, 15, 800, 465));
    // Growing further keeps scaling the picture instead of locking it to
    // the old frame's height.
    let wider = resize_blit((640, 480), (0, 0, 900, 480), margins);
    assert!(wider.destination.2 - wider.destination.0 > 800);
    // Without picture info, the whole frame is fitted uniformly.
    let fallback = resize_blit((320, 180), (0, 0, 160, 500), None);
    assert_eq!(fallback.destination.2 - fallback.destination.0, 160);
    assert_eq!(fallback.destination.3 - fallback.destination.1, 90);
}

#[test]
fn redundant_video_renders_are_skipped() {
    // A new frame always renders.
    assert!(needs_render(true, (900, 555), (900, 555)));
    // A resize renders once at the new size (keeps the aspect correct).
    assert!(needs_render(false, (900, 555), (910, 555)));
    // Repainting the same frame at the same size does not.
    assert!(!needs_render(false, (900, 555), (900, 555)));
    // Nothing rendered yet: mpv has no frame to draw, so rendering would
    // only cost time and leave the target undefined.
    assert!(!needs_render(false, (0, 0), (900, 555)));
    assert!(!needs_render(false, (0, 0), (0, 0)));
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
    let block: i32 = 0;
    let params = render_params(&fbo, &flip, &block);
    assert_eq!(params[0].param_type, mpv::MPV_RENDER_PARAM_OPENGL_FBO);
    assert_eq!(params[1].param_type, mpv::MPV_RENDER_PARAM_FLIP_Y);
    assert_eq!(
        params[2].param_type,
        mpv::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME
    );
    assert_eq!(params[3].param_type, 0, "array must be NULL-terminated");
    unsafe {
        assert_eq!((*(params[0].data as *const mpv_opengl_fbo)).fbo, 7);
        assert_eq!(
            *(params[1].data as *const i32),
            1,
            "FLIP_Y must be 1 for an OpenGL framebuffer"
        );
        assert_eq!(
            *(params[2].data as *const i32),
            0,
            "never block the UI thread on the frame's target time"
        );
    }
}

#[test]
fn update_callback_sets_flag() {
    let flag = AtomicBool::new(false);
    update_callback(&flag as *const AtomicBool as *mut c_void);
    assert!(flag.load(Ordering::SeqCst));
}

#[test]
fn the_frame_shown_latch_is_consumed_once() {
    let renderer = Renderer {
        ctx: std::ptr::null_mut(),
        update_pending: Arc::new(AtomicBool::new(false)),
        frames_shown: Arc::new(AtomicBool::new(true)),
        offscreen: Arc::new(Mutex::new(None)),
    };
    assert!(renderer.take_rendered_frame(), "a painted frame is reported");
    assert!(!renderer.take_rendered_frame(), "and only reported once");
    // No mpv context: never ask libmpv for frames.
    assert!(!renderer.has_pending_frame());
}
