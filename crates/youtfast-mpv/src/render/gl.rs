//! The OpenGL side of the video surface: the framebuffer mpv draws into and
//! mpv's render context with the callbacks it borrows.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::num::NonZeroU32;
use std::sync::Arc;

use eframe::glow::{self, HasContext};

use super::{GetProcAddress, NativeDisplay, RepaintTarget};
use crate::{Error, Handle, ffi};

/// # Safety
///
/// A GL context must be current.
pub(super) unsafe fn restore(gl: &glow::Context, draw: i32, read: i32) {
    unsafe {
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, framebuffer(draw));
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, framebuffer(read));
    }
}

pub(super) fn framebuffer(id: i32) -> Option<glow::NativeFramebuffer> {
    NonZeroU32::new(id as u32).map(glow::NativeFramebuffer)
}

/// The texture mpv draws into, and the framebuffer around it.
pub(super) struct Target {
    pub(super) framebuffer: glow::NativeFramebuffer,
    texture: glow::NativeTexture,
    pub(super) width: i32,
    pub(super) height: i32,
}

impl Target {
    /// # Safety
    ///
    /// A GL context must be current.
    pub(super) unsafe fn new(gl: &glow::Context, width: i32, height: i32) -> Result<Self, String> {
        unsafe {
            let texture = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                width,
                height,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::LINEAR as i32,
            );
            gl.bind_texture(glow::TEXTURE_2D, None);

            let framebuffer = match gl.create_framebuffer() {
                Ok(framebuffer) => framebuffer,
                Err(error) => {
                    gl.delete_texture(texture);
                    return Err(error);
                }
            };
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
            let target = Self {
                framebuffer,
                texture,
                width,
                height,
            };
            if status != glow::FRAMEBUFFER_COMPLETE {
                target.delete(gl);
                return Err(format!("framebuffer incomplete (0x{status:x})"));
            }
            Ok(target)
        }
    }

    /// # Safety
    ///
    /// A GL context must be current.
    pub(super) unsafe fn delete(self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.framebuffer);
            gl.delete_texture(self.texture);
        }
    }
}

/// mpv's OpenGL renderer and the two contexts its callbacks borrow.
pub(super) struct RenderContext {
    pub(super) ptr: *mut ffi::mpv_render_context,
    get_proc_address: *mut GetProcAddress,
    repaint: *mut Arc<RepaintTarget>,
    /// Keeps mpv alive until the renderer is freed, as libmpv requires.
    _mpv: Arc<Handle>,
}

const NONBLOCKING: c_int = 0;

fn render_params(
    fbo: &mut ffi::mpv_opengl_fbo,
    flip_y: &mut c_int,
    block: &mut c_int,
) -> [ffi::mpv_render_param; 4] {
    [
        ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_OPENGL_FBO,
            data: (&raw mut *fbo).cast(),
        },
        ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_FLIP_Y,
            data: (&raw mut *flip_y).cast(),
        },
        ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
            data: (&raw mut *block).cast(),
        },
        ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_INVALID,
            data: std::ptr::null_mut(),
        },
    ]
}

fn skip_render_params(skip: &mut c_int, block: &mut c_int) -> [ffi::mpv_render_param; 3] {
    [
        ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_SKIP_RENDERING,
            data: (&raw mut *skip).cast(),
        },
        ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
            data: (&raw mut *block).cast(),
        },
        ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_INVALID,
            data: std::ptr::null_mut(),
        },
    ]
}

impl RenderContext {
    /// # Safety
    ///
    /// The GL context the video is drawn with must be current.
    pub(super) unsafe fn new(
        mpv: &Arc<Handle>,
        get_proc_address: &GetProcAddress,
        display: NativeDisplay,
        repaint: &Arc<RepaintTarget>,
    ) -> Result<Self, Error> {
        let proc_context = Box::into_raw(Box::new(Arc::clone(get_proc_address)));
        let mut init = ffi::mpv_opengl_init_params {
            get_proc_address: Some(lookup),
            get_proc_address_ctx: proc_context.cast(),
        };
        let mut params = vec![
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_API_TYPE,
                data: ffi::MPV_RENDER_API_TYPE_OPENGL.as_ptr() as *mut c_void,
            },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                data: (&raw mut init).cast(),
            },
        ];
        match display {
            NativeDisplay::Wayland(display) => params.push(ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_WL_DISPLAY,
                data: display,
            }),
            NativeDisplay::X11(display) => params.push(ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_X11_DISPLAY,
                data: display,
            }),
            NativeDisplay::None => {}
        }
        params.push(ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_INVALID,
            data: std::ptr::null_mut(),
        });

        let mut ptr = std::ptr::null_mut();
        // SAFETY: a valid handle and a terminated parameter list whose
        // pointers outlive the call; the caller has the context current.
        let code =
            unsafe { ffi::mpv_render_context_create(&mut ptr, mpv.ptr(), params.as_mut_ptr()) };
        if code < 0 {
            // SAFETY: mpv did not keep the pointer when creation failed.
            drop(unsafe { Box::from_raw(proc_context) });
            return Err(Error::new(code, "creating the OpenGL renderer"));
        }
        let repaint = Box::into_raw(Box::new(Arc::clone(repaint)));
        // SAFETY: the callback only asks egui for a repaint; free() removes
        // it before the context is dropped.
        unsafe {
            ffi::mpv_render_context_set_update_callback(ptr, Some(frame_ready), repaint.cast())
        };
        Ok(Self {
            ptr,
            get_proc_address: proc_context,
            repaint,
            _mpv: Arc::clone(mpv),
        })
    }

    /// Draws the current video frame into `target`, letterboxed to its size.
    ///
    /// # Safety
    ///
    /// The GL context must be current.
    pub(super) unsafe fn render(&self, mut fbo: ffi::mpv_opengl_fbo) -> Result<(), Error> {
        // Never block waiting for the frame's target time: this runs on the
        // UI thread, where mpv's default stalls scrolling and animations.
        let mut block = NONBLOCKING;
        // The framebuffer is blitted 1:1 onto egui's target, which has
        // OpenGL's bottom-up rows like a default framebuffer: mpv flips for
        // that. If the picture ever shows upside down, this is the switch.
        let mut flip_y: c_int = 1;
        let mut params = render_params(&mut fbo, &mut flip_y, &mut block);
        // SAFETY: valid render context and parameters; context current.
        let code = unsafe { ffi::mpv_render_context_render(self.ptr, params.as_mut_ptr()) };
        if code < 0 {
            Err(Error::new(code, "rendering a frame"))
        } else {
            Ok(())
        }
    }

    /// Consumes a frame without drawing or blocking for presentation timing.
    ///
    /// # Safety
    ///
    /// The GL context must be current.
    pub(super) unsafe fn skip_render(&self) -> Result<(), Error> {
        let mut skip: c_int = 1;
        let mut block = NONBLOCKING;
        let mut params = skip_render_params(&mut skip, &mut block);
        // SAFETY: valid render context and terminated params; context current.
        let code = unsafe { ffi::mpv_render_context_render(self.ptr, params.as_mut_ptr()) };
        if code < 0 {
            Err(Error::new(code, "skipping video render"))
        } else {
            Ok(())
        }
    }

    /// The frame mpv is about to render, if this libmpv answers.
    ///
    /// # Safety
    ///
    /// The render context must be valid. Call it from the paint callback.
    pub(super) unsafe fn next_frame_info(&self) -> Option<ffi::mpv_render_frame_info> {
        let mut info = ffi::mpv_render_frame_info::default();
        let param = ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_NEXT_FRAME_INFO,
            data: (&raw mut info).cast(),
        };
        // SAFETY: a valid render context; the call copies the queued frame's
        // description into `info`.
        let code = unsafe { ffi::mpv_render_context_get_info(self.ptr, param) };
        (code >= 0).then_some(info)
    }

    /// # Safety
    ///
    /// The GL context must be current.
    pub(super) unsafe fn free(self) {
        unsafe {
            ffi::mpv_render_context_set_update_callback(self.ptr, None, std::ptr::null_mut());
            ffi::mpv_render_context_free(self.ptr);
            drop(Box::from_raw(self.repaint));
            drop(Box::from_raw(self.get_proc_address));
        }
        // `_mpv` drops here, after the renderer, as libmpv requires.
    }
}

/// mpv's OpenGL function lookup, answered by eframe's.
unsafe extern "C" fn lookup(context: *mut c_void, name: *const c_char) -> *mut c_void {
    // SAFETY: the context is the boxed GetProcAddress RenderContext::new
    // registered, and mpv passes a NUL-terminated name.
    let (get_proc_address, name) =
        unsafe { (&*(context as *const GetProcAddress), CStr::from_ptr(name)) };
    get_proc_address(name) as *mut c_void
}

/// mpv's update callback: a new frame is due. It may run on any thread and
/// must not call back into mpv.
unsafe extern "C" fn frame_ready(context: *mut c_void) {
    // SAFETY: the pointer is the boxed Arc<RepaintTarget> RenderContext::new registered.
    let target = unsafe { &*(context as *const Arc<RepaintTarget>) };
    target.request();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param_int(params: &[ffi::mpv_render_param], kind: ffi::mpv_render_param_type) -> c_int {
        let param = params
            .iter()
            .find(|p| p.type_ == kind)
            .expect("missing expected render param");
        // SAFETY: caller passes params built from live local `c_int` values.
        unsafe { *param.data.cast::<c_int>() }
    }

    #[test]
    fn render_and_skip_params_disable_target_time_blocking() {
        let mut fbo = ffi::mpv_opengl_fbo {
            fbo: 0,
            w: 1,
            h: 1,
            internal_format: 0,
        };
        let mut flip_y: c_int = 1;
        let mut block = NONBLOCKING;
        let render = render_params(&mut fbo, &mut flip_y, &mut block);
        assert_eq!(
            param_int(&render, ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME),
            0
        );
        assert_eq!(
            render.last().map(|p| p.type_),
            Some(ffi::MPV_RENDER_PARAM_INVALID)
        );

        let mut skip: c_int = 1;
        let mut skip_block = NONBLOCKING;
        let skipped = skip_render_params(&mut skip, &mut skip_block);
        assert_eq!(param_int(&skipped, ffi::MPV_RENDER_PARAM_SKIP_RENDERING), 1);
        assert_eq!(
            param_int(&skipped, ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME),
            0
        );
        assert_eq!(
            skipped.last().map(|p| p.type_),
            Some(ffi::MPV_RENDER_PARAM_INVALID)
        );
    }
}
