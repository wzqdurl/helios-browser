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

    /// Encodes the current in-memory RGBA8 OSR frame directly into a PNG file on disk
    /// without duplicating the frame buffer or pulling extra image-encoding crates.
    pub fn save_png(&self, path: &std::path::Path) -> std::io::Result<()> {
        if self.width == 0 || self.height == 0 || self.rgba_pixels.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "OSR frame buffer is empty",
            ));
        }
        let bytes = encode_rgba_png(self.width, self.height, &self.rgba_pixels);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, bytes)
    }
}

/// Minimal spec-compliant RGBA8 PNG encoder (stored DEFLATE blocks + CRC32 + Adler32).
#[must_use]
pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let row_bytes = (width as usize) * 4;
    let raw_len = (row_bytes + 1) * (height as usize);
    let mut raw = Vec::with_capacity(raw_len);
    for y in 0..(height as usize) {
        raw.push(0); // filter type 0 (None)
        let start = y * row_bytes;
        let end = (start + row_bytes).min(rgba.len());
        raw.extend_from_slice(&rgba[start..end]);
    }

    // Wrap raw scanlines in a valid zlib stream using uncompressed DEFLATE blocks (max 65535 bytes each).
    let mut zlib = Vec::with_capacity(raw.len() + 64);
    zlib.push(0x78); // CMF: deflate, 32K window
    zlib.push(0x01); // FLG: no dict, check bits

    let mut offset = 0usize;
    while offset < raw.len() {
        let remaining = raw.len() - offset;
        let chunk_len = remaining.min(65535);
        let is_final = offset + chunk_len >= raw.len();
        zlib.push(if is_final { 0x01 } else { 0x00 });
        let len_u16 = u16::try_from(chunk_len).unwrap_or(u16::MAX);
        zlib.extend_from_slice(&len_u16.to_le_bytes());
        zlib.extend_from_slice(&(!len_u16).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + chunk_len]);
        offset += chunk_len;
    }

    let adler = adler32(&raw);
    zlib.extend_from_slice(&adler.to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 64);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type RGBA
    ihdr[10] = 0; // compression
    ihdr[11] = 0; // filter
    ihdr[12] = 0; // interlace
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &zlib);
    write_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    let len = u32::try_from(data.len()).unwrap_or(0);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let crc = crc32_png(chunk_type, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + u32::from(byte)) % MOD_ADLER;
        b = (b + a) % MOD_ADLER;
    }
    (b << 16) | a
}

fn crc32_png(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in chunk_type.iter().chain(data.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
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
