//! Dedicated macOS CGL context, OpenGL FBO/IOSurface binding, GL fence sync,
//! and libmpv OpenGL render context.
//!
//! Keeping a dedicated offscreen CGL context lets libmpv retain VideoToolbox
//! hardware decoding while eframe renders the UI with `wgpu` on Metal.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::{self, NonNull};
use std::sync::{Arc, OnceLock};

use objc2_core_foundation::CFRetained;
use objc2_io_surface::IOSurfaceRef;

use super::super::ring::FenceStatus;
use super::super::{NONBLOCKING, RepaintTarget, render_params, skip_render_params};
use crate::{Error, Handle, ffi};

type CGLPixelFormatObj = *mut c_void;
type CGLContextObj = *mut c_void;
type CGLError = i32;
type GLenum = u32;
type GLuint = u32;
type GLint = i32;
type GLsizei = i32;
type GLbitfield = u32;
type GLsync = *mut c_void;

const CGL_NO_ERROR: CGLError = 0;
const CGL_PFA_ACCELERATED: u32 = 73;
const CGL_PFA_ALLOW_OFFLINE_RENDERERS: u32 = 96;
const CGL_PFA_OPENGL_PROFILE: u32 = 99;
const CGL_OGLP_VERSION_3_2_CORE: u32 = 0x3200;

const GL_TEXTURE_2D: GLenum = 0x0DE1;
const GL_TEXTURE_RECTANGLE: GLenum = 0x84F5;
const GL_TEXTURE_MIN_FILTER: GLenum = 0x2801;
const GL_TEXTURE_MAG_FILTER: GLenum = 0x2800;
const GL_TEXTURE_WRAP_S: GLenum = 0x2802;
const GL_TEXTURE_WRAP_T: GLenum = 0x2803;
const GL_NEAREST: GLenum = 0x2600;
const GL_LINEAR: GLenum = 0x2601;
const GL_CLAMP_TO_EDGE: GLenum = 0x812F;
const GL_RGBA: GLenum = 0x1908;
pub(super) const GL_RGBA8: GLenum = 0x8058;
const GL_BGRA: GLenum = 0x80E1;
const GL_UNSIGNED_BYTE: GLenum = 0x1401;
const GL_UNSIGNED_INT_8_8_8_8_REV: GLenum = 0x8367;
const GL_FRAMEBUFFER: GLenum = 0x8D40;
const GL_READ_FRAMEBUFFER: GLenum = 0x8CA8;
const GL_DRAW_FRAMEBUFFER: GLenum = 0x8CA9;
const GL_COLOR_ATTACHMENT0: GLenum = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: GLenum = 0x8CD5;
const GL_COLOR_BUFFER_BIT: GLbitfield = 0x0000_4000;
const GL_SCISSOR_TEST: GLenum = 0x0C11;

const GL_SYNC_GPU_COMMANDS_COMPLETE: GLenum = 0x9117;
const GL_SYNC_FLUSH_COMMANDS_BIT: GLbitfield = 0x0000_0001;
const GL_ALREADY_SIGNALED: GLenum = 0x911A;
const GL_TIMEOUT_EXPIRED: GLenum = 0x911B;
const GL_CONDITION_SATISFIED: GLenum = 0x911C;

const RTLD_LAZY: c_int = 0x1;
const RTLD_LOCAL: c_int = 0x4;
const RTLD_DEFAULT: *mut c_void = (-2isize) as *mut c_void;

#[link(name = "OpenGL", kind = "framework")]
unsafe extern "C" {
    fn CGLChoosePixelFormat(
        attribs: *const u32,
        pix: *mut CGLPixelFormatObj,
        npix: *mut GLint,
    ) -> CGLError;
    fn CGLDestroyPixelFormat(pix: CGLPixelFormatObj) -> CGLError;
    fn CGLCreateContext(
        pix: CGLPixelFormatObj,
        share: CGLContextObj,
        ctx: *mut CGLContextObj,
    ) -> CGLError;
    fn CGLDestroyContext(ctx: CGLContextObj) -> CGLError;
    fn CGLSetCurrentContext(ctx: CGLContextObj) -> CGLError;
    fn CGLGetCurrentContext() -> CGLContextObj;
    fn CGLErrorString(error: CGLError) -> *const c_char;
    fn CGLTexImageIOSurface2D(
        ctx: CGLContextObj,
        target: GLenum,
        internal_format: GLenum,
        width: GLsizei,
        height: GLsizei,
        format: GLenum,
        type_: GLenum,
        io_surface: *mut c_void,
        plane: GLuint,
    ) -> CGLError;

    fn glGenTextures(n: GLsizei, textures: *mut GLuint);
    fn glDeleteTextures(n: GLsizei, textures: *const GLuint);
    fn glBindTexture(target: GLenum, texture: GLuint);
    fn glTexImage2D(
        target: GLenum,
        level: GLint,
        internalformat: GLint,
        width: GLsizei,
        height: GLsizei,
        border: GLint,
        format: GLenum,
        type_: GLenum,
        pixels: *const c_void,
    );
    fn glTexParameteri(target: GLenum, pname: GLenum, param: GLint);
    fn glGenFramebuffers(n: GLsizei, framebuffers: *mut GLuint);
    fn glDeleteFramebuffers(n: GLsizei, framebuffers: *const GLuint);
    fn glBindFramebuffer(target: GLenum, framebuffer: GLuint);
    fn glFramebufferTexture2D(
        target: GLenum,
        attachment: GLenum,
        textarget: GLenum,
        texture: GLuint,
        level: GLint,
    );
    fn glCheckFramebufferStatus(target: GLenum) -> GLenum;
    fn glBlitFramebuffer(
        src_x0: GLint,
        src_y0: GLint,
        src_x1: GLint,
        src_y1: GLint,
        dst_x0: GLint,
        dst_y0: GLint,
        dst_x1: GLint,
        dst_y1: GLint,
        mask: GLbitfield,
        filter: GLenum,
    );
    fn glDisable(cap: GLenum);
    fn glFlush();
    fn glFenceSync(condition: GLenum, flags: GLbitfield) -> GLsync;
    fn glClientWaitSync(sync: GLsync, flags: GLbitfield, timeout: u64) -> GLenum;
    fn glDeleteSync(sync: GLsync);
}

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

fn cgl_error_message(error: CGLError) -> String {
    // SAFETY: CGLErrorString returns a static NUL-terminated string for any CGLError.
    let ptr = unsafe { CGLErrorString(error) };
    if ptr.is_null() {
        format!("CGL error {error}")
    } else {
        // SAFETY: non-null static C string from OpenGL.framework.
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

/// Owned offscreen OpenGL 3.2 Core CGL context.
pub(super) struct CglContext {
    raw: NonNull<c_void>,
}

// SAFETY: `CglContext` is owned behind `MetalInner`'s mutex and only made
// current while that mutex is held; `CurrentGuard` restores the previous
// context before releasing the lock.
unsafe impl Send for CglContext {}

impl CglContext {
    pub(super) fn new() -> Result<Self, String> {
        let mut attribs = [
            CGL_PFA_OPENGL_PROFILE,
            CGL_OGLP_VERSION_3_2_CORE,
            CGL_PFA_ACCELERATED,
            CGL_PFA_ALLOW_OFFLINE_RENDERERS,
            0,
        ];
        let mut pix: CGLPixelFormatObj = ptr::null_mut();
        let mut npix: GLint = 0;
        // SAFETY: `attribs` is zero-terminated and `pix`/`npix` are valid out pointers.
        let mut err = unsafe { CGLChoosePixelFormat(attribs.as_ptr(), &mut pix, &mut npix) };
        if err != CGL_NO_ERROR || pix.is_null() {
            // Retry without hardware-only constraint (for example in a VM).
            attribs = [
                CGL_PFA_OPENGL_PROFILE,
                CGL_OGLP_VERSION_3_2_CORE,
                CGL_PFA_ALLOW_OFFLINE_RENDERERS,
                0,
                0,
            ];
            // SAFETY: as above.
            err = unsafe { CGLChoosePixelFormat(attribs.as_ptr(), &mut pix, &mut npix) };
        }
        if err != CGL_NO_ERROR || pix.is_null() {
            return Err(format!(
                "CGLChoosePixelFormat failed: {}",
                cgl_error_message(err)
            ));
        }

        let mut ctx: CGLContextObj = ptr::null_mut();
        // SAFETY: `pix` is a valid pixel format; `share` is null for an independent context.
        let create_err = unsafe { CGLCreateContext(pix, ptr::null_mut(), &mut ctx) };
        // SAFETY: pixel format is no longer needed after CGLCreateContext.
        unsafe {
            CGLDestroyPixelFormat(pix);
        }
        if create_err != CGL_NO_ERROR {
            return Err(format!(
                "CGLCreateContext failed: {}",
                cgl_error_message(create_err)
            ));
        }
        let raw = NonNull::new(ctx)
            .ok_or_else(|| "CGLCreateContext returned a null context".to_owned())?;
        Ok(Self { raw })
    }

    pub(super) fn raw(&self) -> CGLContextObj {
        self.raw.as_ptr()
    }

    /// Makes this CGL context current on the calling thread until the returned
    /// guard drops, restoring whatever context was previously current.
    pub(super) fn make_current(&self) -> Result<CurrentGuard, String> {
        // SAFETY: thread-local CGL query and switch.
        let previous = unsafe { CGLGetCurrentContext() };
        // SAFETY: `self.raw` is a live CGLContextObj.
        let err = unsafe { CGLSetCurrentContext(self.raw.as_ptr()) };
        if err != CGL_NO_ERROR {
            return Err(format!(
                "CGLSetCurrentContext failed: {}",
                cgl_error_message(err)
            ));
        }
        Ok(CurrentGuard { previous })
    }
}

impl Drop for CglContext {
    fn drop(&mut self) {
        // SAFETY: unset current context if it is still ours before destroying.
        unsafe {
            if CGLGetCurrentContext() == self.raw.as_ptr() {
                CGLSetCurrentContext(ptr::null_mut());
            }
            CGLDestroyContext(self.raw.as_ptr());
        }
    }
}

/// Restores the thread's previous CGL context on drop.
pub(super) struct CurrentGuard {
    previous: CGLContextObj,
}

impl Drop for CurrentGuard {
    fn drop(&mut self) {
        // SAFETY: restoring the context pointer captured by `make_current`.
        unsafe {
            CGLSetCurrentContext(self.previous);
        }
    }
}

/// Standard `GL_RGBA8` `GL_TEXTURE_2D` framebuffer that libmpv draws into.
pub(super) struct GlTarget {
    pub(super) fbo: GLuint,
    texture: GLuint,
}

impl GlTarget {
    /// # Safety
    ///
    /// The owning CGL context must be current.
    pub(super) unsafe fn new(width: u32, height: u32) -> Result<Self, String> {
        let w = GLsizei::try_from(width).map_err(|_| "video width exceeds GLsizei".to_owned())?;
        let h = GLsizei::try_from(height).map_err(|_| "video height exceeds GLsizei".to_owned())?;
        let mut texture: GLuint = 0;
        let mut fbo: GLuint = 0;
        // SAFETY: CGL context is current; all pointers are valid locals.
        unsafe {
            glGenTextures(1, &mut texture);
            if texture == 0 {
                return Err("glGenTextures returned 0".to_owned());
            }
            glBindTexture(GL_TEXTURE_2D, texture);
            glTexImage2D(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8 as GLint,
                w,
                h,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                ptr::null(),
            );
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR as GLint);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR as GLint);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE as GLint);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE as GLint);
            glBindTexture(GL_TEXTURE_2D, 0);

            glGenFramebuffers(1, &mut fbo);
            if fbo == 0 {
                glDeleteTextures(1, &texture);
                return Err("glGenFramebuffers returned 0".to_owned());
            }
            glBindFramebuffer(GL_FRAMEBUFFER, fbo);
            glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                texture,
                0,
            );
            let status = glCheckFramebufferStatus(GL_FRAMEBUFFER);
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            if status != GL_FRAMEBUFFER_COMPLETE {
                glDeleteFramebuffers(1, &fbo);
                glDeleteTextures(1, &texture);
                return Err(format!("mpv GL FBO incomplete (0x{status:x})"));
            }
        }
        Ok(Self { fbo, texture })
    }

    /// # Safety
    ///
    /// The owning CGL context must be current.
    pub(super) unsafe fn delete(self) {
        // SAFETY: caller holds the owning CGL context current.
        unsafe {
            glDeleteFramebuffers(1, &self.fbo);
            glDeleteTextures(1, &self.texture);
        }
    }
}

/// `GL_TEXTURE_RECTANGLE` + FBO bound to an `IOSurface` via `CGLTexImageIOSurface2D`.
pub(super) struct IoSurfaceGlTarget {
    pub(super) fbo: GLuint,
    texture: GLuint,
}

impl IoSurfaceGlTarget {
    /// # Safety
    ///
    /// `cgl` must be current on the calling thread and `surface` must remain
    /// alive at least as long as the returned target.
    pub(super) unsafe fn new(
        cgl: &CglContext,
        surface: &CFRetained<IOSurfaceRef>,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let w = GLsizei::try_from(width).map_err(|_| "IOSurface width overflow".to_owned())?;
        let h = GLsizei::try_from(height).map_err(|_| "IOSurface height overflow".to_owned())?;
        let mut texture: GLuint = 0;
        let mut fbo: GLuint = 0;
        // SAFETY: CGL context is current; `surface` is a valid retained IOSurfaceRef.
        unsafe {
            glGenTextures(1, &mut texture);
            if texture == 0 {
                return Err("glGenTextures returned 0 for IOSurface".to_owned());
            }
            glBindTexture(GL_TEXTURE_RECTANGLE, texture);
            glTexParameteri(
                GL_TEXTURE_RECTANGLE,
                GL_TEXTURE_MIN_FILTER,
                GL_LINEAR as GLint,
            );
            glTexParameteri(
                GL_TEXTURE_RECTANGLE,
                GL_TEXTURE_MAG_FILTER,
                GL_LINEAR as GLint,
            );
            glTexParameteri(
                GL_TEXTURE_RECTANGLE,
                GL_TEXTURE_WRAP_S,
                GL_CLAMP_TO_EDGE as GLint,
            );
            glTexParameteri(
                GL_TEXTURE_RECTANGLE,
                GL_TEXTURE_WRAP_T,
                GL_CLAMP_TO_EDGE as GLint,
            );
            let err = CGLTexImageIOSurface2D(
                cgl.raw(),
                GL_TEXTURE_RECTANGLE,
                GL_RGBA,
                w,
                h,
                GL_BGRA,
                GL_UNSIGNED_INT_8_8_8_8_REV,
                CFRetained::as_ptr(surface).as_ptr().cast(),
                0,
            );
            glBindTexture(GL_TEXTURE_RECTANGLE, 0);
            if err != CGL_NO_ERROR {
                glDeleteTextures(1, &texture);
                return Err(format!(
                    "CGLTexImageIOSurface2D failed: {}",
                    cgl_error_message(err)
                ));
            }

            glGenFramebuffers(1, &mut fbo);
            if fbo == 0 {
                glDeleteTextures(1, &texture);
                return Err("glGenFramebuffers returned 0 for IOSurface".to_owned());
            }
            glBindFramebuffer(GL_FRAMEBUFFER, fbo);
            glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_RECTANGLE,
                texture,
                0,
            );
            let status = glCheckFramebufferStatus(GL_FRAMEBUFFER);
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            if status != GL_FRAMEBUFFER_COMPLETE {
                glDeleteFramebuffers(1, &fbo);
                glDeleteTextures(1, &texture);
                return Err(format!("IOSurface GL FBO incomplete (0x{status:x})"));
            }
        }
        Ok(Self { fbo, texture })
    }

    /// # Safety
    ///
    /// The owning CGL context must be current.
    pub(super) unsafe fn delete(self) {
        // SAFETY: caller holds the owning CGL context current.
        unsafe {
            glDeleteFramebuffers(1, &self.fbo);
            glDeleteTextures(1, &self.texture);
        }
    }
}

/// An OpenGL fence sync object guarding a GPU blit into an `IOSurface` slot.
pub(super) struct GlFence(NonNull<c_void>);

// SAFETY: `GlFence` is owned inside `MetalInner` behind its mutex and only
// queried/deleted while the owning CGL context is current.
unsafe impl Send for GlFence {}

impl GlFence {
    /// Copies `src_fbo` into `dst_fbo` on the GPU, inserts a fence, and
    /// flushes the GL command stream without calling `glFinish`.
    ///
    /// # Safety
    ///
    /// The owning CGL context must be current and both FBOs must be complete
    /// with dimensions `width` × `height`.
    pub(super) unsafe fn blit_and_fence(
        src_fbo: GLuint,
        dst_fbo: GLuint,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let w = GLint::try_from(width).map_err(|_| "video width exceeds GLint".to_owned())?;
        let h = GLint::try_from(height).map_err(|_| "video height exceeds GLint".to_owned())?;
        // SAFETY: CGL context is current; scissor is disabled because libmpv
        // may leave GL_SCISSOR_TEST enabled from its render pass.
        unsafe {
            glDisable(GL_SCISSOR_TEST);
            glBindFramebuffer(GL_READ_FRAMEBUFFER, src_fbo);
            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, dst_fbo);
            glBlitFramebuffer(0, 0, w, h, 0, 0, w, h, GL_COLOR_BUFFER_BIT, GL_NEAREST);
            glBindFramebuffer(GL_READ_FRAMEBUFFER, 0);
            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, 0);
            let sync = glFenceSync(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
            glFlush();
            NonNull::new(sync)
                .map(Self)
                .ok_or_else(|| "glFenceSync returned null".to_owned())
        }
    }

    /// Non-blocking poll of whether the GPU copy has completed.
    ///
    /// # Safety
    ///
    /// The owning CGL context must be current.
    pub(super) unsafe fn poll(&self) -> FenceStatus {
        // SAFETY: valid GLsync and owning CGL context is current.
        classify_wait_status(unsafe { glClientWaitSync(self.0.as_ptr(), 0, 0) })
    }

    /// Waits up to `timeout_ns` nanoseconds for the GPU copy to complete.
    ///
    /// # Safety
    ///
    /// The owning CGL context must be current.
    pub(super) unsafe fn wait(&self, timeout_ns: u64) -> FenceStatus {
        // SAFETY: valid GLsync and owning CGL context is current.
        classify_wait_status(unsafe {
            glClientWaitSync(self.0.as_ptr(), GL_SYNC_FLUSH_COMMANDS_BIT, timeout_ns)
        })
    }

    /// # Safety
    ///
    /// The owning CGL context must be current.
    pub(super) unsafe fn delete(self) {
        // SAFETY: valid GLsync and owning CGL context is current.
        unsafe {
            glDeleteSync(self.0.as_ptr());
        }
    }
}

fn classify_wait_status(status: GLenum) -> FenceStatus {
    match status {
        GL_ALREADY_SIGNALED | GL_CONDITION_SATISFIED => FenceStatus::Signaled,
        GL_TIMEOUT_EXPIRED => FenceStatus::Pending,
        _ => FenceStatus::Failed,
    }
}

/// mpv's OpenGL render context attached to our dedicated CGL context.
pub(super) struct CglRenderContext {
    pub(super) ptr: *mut ffi::mpv_render_context,
    repaint: *mut Arc<RepaintTarget>,
    /// Keeps mpv alive until the renderer is freed, as libmpv requires.
    _mpv: Arc<Handle>,
}

// SAFETY: `ptr` and `repaint` are owned exclusively by `MetalInner` behind its
// mutex; `mpv_render_context_free` unregisters the callback before `repaint`
// is dropped.
unsafe impl Send for CglRenderContext {}

impl CglRenderContext {
    /// # Safety
    ///
    /// The owning CGL context must be current.
    pub(super) unsafe fn new(
        mpv: &Arc<Handle>,
        repaint: &Arc<RepaintTarget>,
    ) -> Result<Self, Error> {
        let mut init = ffi::mpv_opengl_init_params {
            get_proc_address: Some(lookup_opengl_symbol),
            get_proc_address_ctx: ptr::null_mut(),
        };
        let mut params = [
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_API_TYPE,
                data: ffi::MPV_RENDER_API_TYPE_OPENGL.as_ptr() as *mut c_void,
            },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                data: (&raw mut init).cast(),
            },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        let mut ptr = ptr::null_mut();
        // SAFETY: valid handle, terminated param list, CGL context current.
        let code =
            unsafe { ffi::mpv_render_context_create(&mut ptr, mpv.ptr(), params.as_mut_ptr()) };
        if code < 0 {
            return Err(Error::new(code, "creating the CGL OpenGL renderer"));
        }
        let repaint = Box::into_raw(Box::new(Arc::clone(repaint)));
        // SAFETY: `free` removes the callback before dropping `repaint`.
        unsafe {
            ffi::mpv_render_context_set_update_callback(ptr, Some(frame_ready), repaint.cast());
        }
        Ok(Self {
            ptr,
            repaint,
            _mpv: Arc::clone(mpv),
        })
    }

    /// Renders into `fbo` with top-down rows (`FLIP_Y = 0`) matching Metal /
    /// `IOSurface` coordinates, without blocking for target presentation time.
    ///
    /// # Safety
    ///
    /// The owning CGL context must be current.
    pub(super) unsafe fn render(&self, mut fbo: ffi::mpv_opengl_fbo) -> Result<(), Error> {
        let mut block = NONBLOCKING;
        // Metal textures and IOSurface memory place row 0 at the top; mpv's
        // FLIP_Y = 0 writes row 0 = top of the video directly.
        let mut flip_y: c_int = 0;
        let mut params = render_params(&mut fbo, &mut flip_y, &mut block);
        // SAFETY: valid render context and terminated params; CGL current.
        let code = unsafe { ffi::mpv_render_context_render(self.ptr, params.as_mut_ptr()) };
        if code < 0 {
            Err(Error::new(code, "rendering a frame"))
        } else {
            Ok(())
        }
    }

    /// Consumes a queued frame without drawing or blocking for presentation timing.
    ///
    /// # Safety
    ///
    /// The owning CGL context must be current.
    pub(super) unsafe fn skip_render(&self) -> Result<(), Error> {
        let mut skip: c_int = 1;
        let mut block = NONBLOCKING;
        let mut params = skip_render_params(&mut skip, &mut block);
        // SAFETY: valid render context and terminated params; CGL current.
        let code = unsafe { ffi::mpv_render_context_render(self.ptr, params.as_mut_ptr()) };
        if code < 0 {
            Err(Error::new(code, "skipping video render"))
        } else {
            Ok(())
        }
    }

    /// # Safety
    ///
    /// The render context must be valid and the owning CGL context current.
    pub(super) unsafe fn next_frame_info(&self) -> Option<ffi::mpv_render_frame_info> {
        let mut info = ffi::mpv_render_frame_info::default();
        let param = ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_NEXT_FRAME_INFO,
            data: (&raw mut info).cast(),
        };
        // SAFETY: valid render context; copies queued frame info into `info`.
        let code = unsafe { ffi::mpv_render_context_get_info(self.ptr, param) };
        (code >= 0).then_some(info)
    }

    /// Detaches the mpv update callback without requiring the GL context to be
    /// current (safe to call from any thread before leaking at final shutdown).
    pub(super) fn detach_callback(&self) {
        // SAFETY: `mpv_render_context_set_update_callback` is thread-safe and
        // does not require the GL context current.
        unsafe {
            ffi::mpv_render_context_set_update_callback(self.ptr, None, ptr::null_mut());
        }
    }

    /// # Safety
    ///
    /// The owning CGL context must be current.
    pub(super) unsafe fn free(self) {
        // SAFETY: remove update callback before freeing render context and
        // boxed `RepaintTarget`; `_mpv` drops afterward.
        unsafe {
            ffi::mpv_render_context_set_update_callback(self.ptr, None, ptr::null_mut());
            ffi::mpv_render_context_free(self.ptr);
            drop(Box::from_raw(self.repaint));
        }
    }
}

fn opengl_framework_handle() -> *mut c_void {
    static HANDLE: OnceLock<usize> = OnceLock::new();
    let addr = *HANDLE.get_or_init(|| {
        // SAFETY: static path to macOS system OpenGL framework; kept open for
        // the lifetime of the process.
        let handle = unsafe {
            dlopen(
                c"/System/Library/Frameworks/OpenGL.framework/OpenGL".as_ptr(),
                RTLD_LAZY | RTLD_LOCAL,
            )
        };
        if handle.is_null() {
            RTLD_DEFAULT as usize
        } else {
            handle as usize
        }
    });
    addr as *mut c_void
}

unsafe extern "C" fn lookup_opengl_symbol(_ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    if name.is_null() {
        return ptr::null_mut();
    }
    let handle = opengl_framework_handle();
    // SAFETY: `handle` is a valid dlopen handle or RTLD_DEFAULT, and mpv
    // passes a NUL-terminated GL symbol name.
    unsafe { dlsym(handle, name) }
}

unsafe extern "C" fn frame_ready(context: *mut c_void) {
    // SAFETY: registered by `CglRenderContext::new` and removed in `free`.
    let target = unsafe { &*(context as *const Arc<RepaintTarget>) };
    target.request();
}
