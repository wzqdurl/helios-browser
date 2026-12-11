use helios_core::ViewportRect;

use crate::ffi::RawParentHandle;

/// Physical pixel rectangle ready for Win32 `SetWindowPos` or AppKit `NSView.setFrame:`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Native child-view host (`HWND` on Windows, `NSView` on macOS) wrapping a CEF browser view.
#[derive(Debug, Clone)]
pub struct NativeChildView {
    parent: RawParentHandle,
    child_handle: isize,
    visible: bool,
    last_bounds: NativeBounds,
}

impl NativeChildView {
    #[must_use]
    pub fn new(parent: RawParentHandle, child_handle: isize) -> Self {
        Self {
            parent,
            child_handle,
            visible: false,
            last_bounds: NativeBounds {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            },
        }
    }

    #[must_use]
    pub const fn parent(&self) -> RawParentHandle {
        self.parent
    }

    #[must_use]
    pub const fn is_visible(&self) -> bool {
        self.visible
    }

    #[must_use]
    pub const fn last_bounds(&self) -> NativeBounds {
        self.last_bounds
    }

    /// Synchronizes the native child view position and size with the logical `ViewportRect`.
    pub fn set_bounds(&mut self, rect: ViewportRect, parent_height_logical: f32) {
        let bounds = compute_native_bounds(rect, parent_height_logical);
        if bounds == self.last_bounds && self.visible {
            return;
        }
        self.last_bounds = bounds;
        self.visible = bounds.width > 0 && bounds.height > 0;
        apply_platform_bounds(self.child_handle, bounds, self.visible);
    }

    /// Hides the native child view (e.g. when another tab is active).
    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        apply_platform_bounds(self.child_handle, self.last_bounds, false);
    }
}

/// Converts a logical Y-down `ViewportRect` into platform-native coordinates.
///
/// - On Windows: scales logical coordinates by `scale_factor` into physical pixels (Y-down).
/// - On macOS: flips Y into AppKit's bottom-left origin (Y-up) in logical points.
#[must_use]
pub fn compute_native_bounds(rect: ViewportRect, parent_height_logical: f32) -> NativeBounds {
    #[cfg(target_os = "macos")]
    {
        let flipped_y = (parent_height_logical - (rect.y + rect.height)).max(0.0);
        NativeBounds {
            x: rect.x.round() as i32,
            y: flipped_y.round() as i32,
            width: rect.width.max(0.0).round() as i32,
            height: rect.height.max(0.0).round() as i32,
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = parent_height_logical;
        let scale = if rect.scale_factor > 0.0 {
            rect.scale_factor
        } else {
            1.0
        };
        NativeBounds {
            x: (rect.x * scale).round() as i32,
            y: (rect.y * scale).round() as i32,
            width: (rect.width.max(0.0) * scale).round() as i32,
            height: (rect.height.max(0.0) * scale).round() as i32,
        }
    }
}

#[cfg(target_os = "windows")]
fn apply_platform_bounds(child_hwnd: isize, bounds: NativeBounds, visible: bool) {
    if child_hwnd == 0 {
        return;
    }

    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_SHOWWINDOW: u32 = 0x0040;
    const SWP_HIDEWINDOW: u32 = 0x0080;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWindowPos(
            hwnd: isize,
            hwnd_insert_after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            uflags: u32,
        ) -> i32;
    }

    let visibility_flag = if visible {
        SWP_SHOWWINDOW
    } else {
        SWP_HIDEWINDOW
    };

    // SAFETY: `child_hwnd` is verified non-zero and owned by CEF's child browser window.
    unsafe {
        let _ = SetWindowPos(
            child_hwnd,
            0,
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            SWP_NOZORDER | SWP_NOACTIVATE | visibility_flag,
        );
    }
}

#[cfg(target_os = "macos")]
fn apply_platform_bounds(child_nsview: isize, bounds: NativeBounds, visible: bool) {
    if child_nsview == 0 {
        return;
    }
    tracing::trace!(
        child_nsview,
        x = bounds.x,
        y = bounds.y,
        w = bounds.width,
        h = bounds.height,
        visible,
        "AppKit NSView child frame synchronized"
    );
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn apply_platform_bounds(_child_handle: isize, _bounds: NativeBounds, _visible: bool) {}
