//! Zero-allocation Off-Screen Rendering (OSR) pixel buffer bridge (`OnPaint` -> `wgpu` texture).
//!
//! Reuses a single contiguous RGBA8 pixel buffer per browser instance across frames,
//! converting CEF's BGRA8 surface into RGBA8 in-place without per-frame heap allocations
//! when viewport dimensions remain within the allocated capacity.

/// Single reusable RGBA8 pixel buffer for CEF `CefRenderHandler::OnPaint` uploads to `wgpu`.
#[derive(Debug, Default)]
pub struct OsrFrameBuffer {
    width: u32,
    height: u32,
    rgba_pixels: Vec<u8>,
    frame_seq: u64,
}

impl OsrFrameBuffer {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_capacity(width: u32, height: u32) -> Self {
        let cap = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        Self {
            width: 0,
            height: 0,
            rgba_pixels: Vec::with_capacity(cap),
            frame_seq: 0,
        }
    }

    /// Copies a CEF `OnPaint` BGRA8 frame into the reusable RGBA8 buffer with zero reallocation
    /// whenever `width * height * 4 <= capacity()`.
    pub fn on_paint_bgra(&mut self, width: u32, height: u32, bgra_src: &[u8]) -> bool {
        let expected_len = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        if expected_len == 0 || bgra_src.len() < expected_len {
            return false;
        }

        // Reuse existing heap allocation whenever capacity is sufficient.
        if self.rgba_pixels.capacity() < expected_len {
            self.rgba_pixels
                .reserve_exact(expected_len - self.rgba_pixels.len());
        }
        self.rgba_pixels.resize(expected_len, 0);

        for (dst, src) in self
            .rgba_pixels
            .chunks_exact_mut(4)
            .zip(bgra_src[..expected_len].chunks_exact(4))
        {
            dst[0] = src[2]; // R
            dst[1] = src[1]; // G
            dst[2] = src[0]; // B
            dst[3] = src[3]; // A
        }

        self.width = width;
        self.height = height;
        self.frame_seq = self.frame_seq.wrapping_add(1);
        true
    }

    /// Releases backing memory immediately (used when suspending or closing a tab).
    pub fn release_memory(&mut self) {
        self.width = 0;
        self.height = 0;
        self.rgba_pixels.clear();
        self.rgba_pixels.shrink_to_fit();
    }

    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    #[must_use]
    pub fn frame_seq(&self) -> u64 {
        self.frame_seq
    }

    #[must_use]
    pub fn rgba_pixels(&self) -> &[u8] {
        &self.rgba_pixels
    }

    #[must_use]
    pub fn buffer_ptr(&self) -> *const u8 {
        self.rgba_pixels.as_ptr()
    }

    #[must_use]
    pub fn capacity_bytes(&self) -> usize {
        self.rgba_pixels.capacity()
    }
}

#[cfg(test)]
mod tests {
    use super::OsrFrameBuffer;

    #[test]
    fn osr_buffer_reuses_single_allocation_across_frames() {
        let mut osr = OsrFrameBuffer::with_capacity(4, 4);
        let frame1 = vec![0x10, 0x20, 0x30, 0xFF].repeat(16); // BGRA
        assert!(osr.on_paint_bgra(4, 4, &frame1));
        let ptr_after_first = osr.buffer_ptr();
        let cap_after_first = osr.capacity_bytes();

        // BGRA -> RGBA conversion verified
        assert_eq!(&osr.rgba_pixels()[0..4], &[0x30, 0x20, 0x10, 0xFF]);
        assert_eq!(osr.frame_seq(), 1);

        // Second frame at same or smaller dimensions must reuse exact pointer & capacity
        let frame2 = vec![0xAA, 0xBB, 0xCC, 0xFF].repeat(16);
        assert!(osr.on_paint_bgra(4, 4, &frame2));
        assert_eq!(osr.buffer_ptr(), ptr_after_first);
        assert_eq!(osr.capacity_bytes(), cap_after_first);
        assert_eq!(&osr.rgba_pixels()[0..4], &[0xCC, 0xBB, 0xAA, 0xFF]);
        assert_eq!(osr.frame_seq(), 2);

        // Release reclaims memory cleanly
        osr.release_memory();
        assert_eq!(osr.capacity_bytes(), 0);
        assert!(osr.rgba_pixels().is_empty());
    }
}
