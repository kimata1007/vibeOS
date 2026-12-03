//! Bounded software raster operations for packed 32-bit RGB framebuffers.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PixelFormat {
    Rgb,
    Bgr,
}

/// A clipped drawing surface over caller-owned 32-bit pixels.
pub struct Canvas<'a> {
    pixels: &'a mut [u32],
    width: u32,
    height: u32,
    stride: u32,
    format: PixelFormat,
}

impl<'a> Canvas<'a> {
    pub fn new(
        pixels: &'a mut [u32],
        width: u32,
        height: u32,
        stride: u32,
        format: PixelFormat,
    ) -> Option<Self> {
        if width == 0 || height == 0 || width > stride {
            return None;
        }
        let required = (stride as usize).checked_mul(height as usize)?;
        if required > pixels.len() {
            return None;
        }
        Some(Self {
            pixels,
            width,
            height,
            stride,
            format,
        })
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn clear(&mut self, color: [u8; 3]) {
        self.fill_rect_i64(0, 0, self.width as i64, self.height as i64, color);
    }

    pub fn put_pixel(&mut self, x: i32, y: i32, color: [u8; 3]) {
        self.put_pixel_i64(x as i64, y as i64, color);
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, width: u32, height: u32, color: [u8; 3]) {
        self.fill_rect_i64(x as i64, y as i64, width as i64, height as i64, color);
    }

    pub fn stroke_rect(&mut self, x: i32, y: i32, width: u32, height: u32, color: [u8; 3]) {
        if width == 0 || height == 0 {
            return;
        }
        let x = x as i64;
        let y = y as i64;
        let right = x + width as i64 - 1;
        let bottom = y + height as i64 - 1;
        self.fill_rect_i64(x, y, width as i64, 1, color);
        if height > 1 {
            self.fill_rect_i64(x, bottom, width as i64, 1, color);
        }
        self.fill_rect_i64(x, y, 1, height as i64, color);
        if width > 1 {
            self.fill_rect_i64(right, y, 1, height as i64, color);
        }
    }

    pub fn draw_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: [u8; 3]) {
        let Some((mut x0, mut y0, x1, y1)) =
            self.clip_line(x0 as i128, y0 as i128, x1 as i128, y1 as i128)
        else {
            return;
        };
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut error = dx + dy;
        loop {
            self.put_pixel_i64(x0, y0, color);
            if x0 == x1 && y0 == y1 {
                break;
            }
            let twice_error = 2 * error;
            if twice_error >= dy {
                error += dy;
                x0 += sx;
            }
            if twice_error <= dx {
                error += dx;
                y0 += sy;
            }
        }
    }

    pub fn draw_text(&mut self, x: i32, y: i32, text: &[u8], color: [u8; 3], scale: u32) {
        if scale == 0 {
            return;
        }
        let cell = 8i64 * scale as i64;
        let mut origin_x = x as i64;
        let mut origin_y = y as i64;
        for &byte in text {
            if byte == b'\n' {
                origin_x = x as i64;
                origin_y = origin_y.saturating_add(cell);
                continue;
            }
            let code = if (0x20..=0x7f).contains(&byte) {
                byte
            } else {
                b'?'
            };
            let glyph = &crate::font8x8::BASIC[(code - 0x20) as usize];
            for (row, bits) in glyph.iter().enumerate() {
                for column in 0..8 {
                    if bits & (1 << column) != 0 {
                        let px = origin_x.saturating_add(column * scale as i64);
                        let py = origin_y.saturating_add(row as i64 * scale as i64);
                        self.fill_rect_i64(px, py, scale as i64, scale as i64, color);
                    }
                }
            }
            origin_x = origin_x.saturating_add(cell);
        }
    }

    /// Draw a small clipped black-and-white pointer whose tip is at `(x, y)`.
    pub fn draw_pointer_cursor(&mut self, x: i32, y: i32) {
        const CURSOR: [&[u8]; 15] = [
            b"#          ",
            b"##         ",
            b"#o#        ",
            b"#oo#       ",
            b"#ooo#      ",
            b"#oooo#     ",
            b"#ooooo#    ",
            b"#oooooo#   ",
            b"#ooooooo#  ",
            b"#oooooooo# ",
            b"#ooooo##   ",
            b"#oo#o##    ",
            b"#o# #o#    ",
            b"##   ##    ",
            b"#     #    ",
        ];
        for (row, pixels) in CURSOR.iter().enumerate() {
            for (column, pixel) in pixels.iter().enumerate() {
                let color = match pixel {
                    b'#' => [0, 0, 0],
                    b'o' => [255, 255, 255],
                    _ => continue,
                };
                self.put_pixel_i64(x as i64 + column as i64, y as i64 + row as i64, color);
            }
        }
    }

    /// Draw a filled desktop window with a title bar and close control.
    pub fn draw_window_frame(&mut self, x: i32, y: i32, width: u32, height: u32, title: &[u8]) {
        if width == 0 || height == 0 {
            return;
        }
        self.fill_rect(x, y, width, height, [24, 34, 49]);
        let title_height = height.min(26);
        self.fill_rect(x, y, width, title_height, [38, 55, 76]);
        self.draw_text(
            x.saturating_add(10),
            y.saturating_add(8),
            title,
            [241, 246, 252],
            1,
        );
        if width >= 22 && title_height >= 18 {
            let close_x = x.saturating_add(width.min(i32::MAX as u32) as i32 - 20);
            self.stroke_rect(close_x, y.saturating_add(4), 14, 14, [224, 107, 125]);
            self.draw_text(
                close_x.saturating_add(3),
                y.saturating_add(7),
                b"x",
                [255, 225, 230],
                1,
            );
        }
        self.stroke_rect(x, y, width, height, [50, 67, 86]);
    }

    /// Draw a labeled button with a simple pressed/unpressed visual state.
    pub fn draw_button(
        &mut self,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        label: &[u8],
        pressed: bool,
    ) {
        if width == 0 || height == 0 {
            return;
        }
        let fill = if pressed { [38, 82, 94] } else { [47, 66, 88] };
        self.fill_rect(x, y, width, height, fill);
        self.stroke_rect(x, y, width, height, [111, 168, 220]);
        self.draw_text(
            x.saturating_add(8),
            y.saturating_add(6),
            label,
            [241, 246, 252],
            1,
        );
    }

    /// Draw a clipped text-entry field; `focused` selects its accent border.
    pub fn draw_text_field(
        &mut self,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        text: &[u8],
        focused: bool,
    ) {
        if width == 0 || height == 0 {
            return;
        }
        self.fill_rect(x, y, width, height, [238, 243, 248]);
        let border = if focused {
            [64, 196, 178]
        } else {
            [112, 132, 154]
        };
        self.stroke_rect(x, y, width, height, border);
        self.draw_text(
            x.saturating_add(7),
            y.saturating_add(5),
            text,
            [38, 52, 69],
            1,
        );
    }

    fn fill_rect_i64(&mut self, x: i64, y: i64, width: i64, height: i64, color: [u8; 3]) {
        if width <= 0 || height <= 0 {
            return;
        }
        let left = x.clamp(0, self.width as i64);
        let top = y.clamp(0, self.height as i64);
        let right = x.saturating_add(width).clamp(0, self.width as i64);
        let bottom = y.saturating_add(height).clamp(0, self.height as i64);
        if left >= right || top >= bottom {
            return;
        }
        for py in top..bottom {
            for px in left..right {
                self.put_pixel_i64(px, py, color);
            }
        }
    }

    fn put_pixel_i64(&mut self, x: i64, y: i64, color: [u8; 3]) {
        if x < 0 || y < 0 || x >= self.width as i64 || y >= self.height as i64 {
            return;
        }
        let [r, g, b] = color;
        let bytes = match self.format {
            PixelFormat::Rgb => [r, g, b, 0],
            PixelFormat::Bgr => [b, g, r, 0],
        };
        let index = y as usize * self.stride as usize + x as usize;
        // SAFETY: Canvas::new verifies stride*height <= slice length; x/y are clipped.
        unsafe {
            core::ptr::write_volatile(
                self.pixels.as_mut_ptr().add(index),
                u32::from_le_bytes(bytes),
            );
        }
    }

    fn clip_line(
        &self,
        mut x0: i128,
        mut y0: i128,
        mut x1: i128,
        mut y1: i128,
    ) -> Option<(i64, i64, i64, i64)> {
        let max_x = self.width as i128 - 1;
        let max_y = self.height as i128 - 1;
        for _ in 0..8 {
            let out0 = outcode(x0, y0, max_x, max_y);
            let out1 = outcode(x1, y1, max_x, max_y);
            if out0 | out1 == 0 {
                return Some((x0 as i64, y0 as i64, x1 as i64, y1 as i64));
            }
            if out0 & out1 != 0 {
                return None;
            }
            let outside = if out0 != 0 { out0 } else { out1 };
            let (x, y) = if outside & TOP != 0 {
                let y = 0;
                let x = x0 + (x1 - x0) * (y - y0) / (y1 - y0);
                (x, y)
            } else if outside & BOTTOM != 0 {
                let y = max_y;
                let x = x0 + (x1 - x0) * (y - y0) / (y1 - y0);
                (x, y)
            } else if outside & RIGHT != 0 {
                let x = max_x;
                let y = y0 + (y1 - y0) * (x - x0) / (x1 - x0);
                (x, y)
            } else {
                let x = 0;
                let y = y0 + (y1 - y0) * (x - x0) / (x1 - x0);
                (x, y)
            };
            if outside == out0 {
                x0 = x;
                y0 = y;
            } else {
                x1 = x;
                y1 = y;
            }
        }
        None
    }
}

const LEFT: u8 = 1;
const RIGHT: u8 = 2;
const TOP: u8 = 4;
const BOTTOM: u8 = 8;

fn outcode(x: i128, y: i128, max_x: i128, max_y: i128) -> u8 {
    let mut code = 0;
    if x < 0 {
        code |= LEFT;
    } else if x > max_x {
        code |= RIGHT;
    }
    if y < 0 {
        code |= TOP;
    } else if y > max_y {
        code |= BOTTOM;
    }
    code
}

#[cfg(test)]
mod tests {
    use super::{Canvas, PixelFormat};

    #[test]
    fn writes_rgb_and_bgr_pixels_without_touching_stride_padding() {
        let mut rgb = [u32::MAX; 8];
        let mut canvas = Canvas::new(&mut rgb, 3, 2, 4, PixelFormat::Rgb).unwrap();
        canvas.put_pixel(2, 1, [1, 2, 3]);
        drop(canvas);
        assert_eq!(rgb[6], 0x0003_0201);
        assert_eq!(rgb[7], u32::MAX);

        let mut bgr = [0; 4];
        let mut canvas = Canvas::new(&mut bgr, 1, 1, 1, PixelFormat::Bgr).unwrap();
        canvas.put_pixel(0, 0, [1, 2, 3]);
        drop(canvas);
        assert_eq!(bgr[0], 0x0001_0203);
    }

    #[test]
    fn rejects_invalid_surfaces_and_clips_filled_rectangles() {
        let mut too_small = [0; 3];
        assert!(Canvas::new(&mut too_small, 2, 2, 2, PixelFormat::Rgb).is_none());
        let mut pixels = [0; 6];
        let mut canvas = Canvas::new(&mut pixels, 2, 2, 3, PixelFormat::Rgb).unwrap();
        canvas.fill_rect(-1, 1, 3, u32::MAX, [9, 8, 7]);
        assert_eq!(pixels[0], 0);
        assert_eq!(pixels[3], 0x0007_0809);
        assert_eq!(pixels[4], 0x0007_0809);
        assert_eq!(pixels[5], 0);
    }

    #[test]
    fn clips_lines_and_draws_outline_rectangles() {
        let mut pixels = [0; 25];
        let mut canvas = Canvas::new(&mut pixels, 5, 5, 5, PixelFormat::Rgb).unwrap();
        canvas.draw_line(-10, 2, 10, 2, [255, 0, 0]);
        canvas.stroke_rect(1, 1, 3, 3, [0, 255, 0]);
        assert_eq!(pixels[2 * 5], 0x0000_00ff);
        assert_eq!(pixels[2 * 5 + 4], 0x0000_00ff);
        assert_eq!(pixels[1 * 5 + 1], 0x0000_ff00);
        assert_eq!(pixels[2 * 5 + 2], 0x0000_00ff);
        assert_eq!(pixels[3 * 5 + 3], 0x0000_ff00);
    }

    #[test]
    fn draws_ascii_bitmap_text_and_handles_offscreen_origins() {
        let mut pixels = [0; 16 * 16];
        let mut canvas = Canvas::new(&mut pixels, 16, 16, 16, PixelFormat::Rgb).unwrap();
        canvas.draw_text(-4, 0, b"A?", [255, 255, 255], 1);
        drop(canvas);
        assert!(pixels.iter().any(|pixel| *pixel != 0));
    }

    #[test]
    fn draws_clipped_pointer_cursor_without_touching_stride_padding() {
        let mut pixels = [0x0012_3456; 17 * 16];
        let mut canvas = Canvas::new(&mut pixels, 16, 16, 17, PixelFormat::Rgb).unwrap();
        canvas.draw_pointer_cursor(-1, -1);
        canvas.draw_pointer_cursor(15, 15);
        drop(canvas);

        assert_eq!(pixels[0], 0x0000_0000);
        assert_eq!(pixels[17], 0x00ff_ffff);
        assert_eq!(pixels[16], 0x0012_3456);
        assert_eq!(pixels[15 * 17 + 15], 0);
    }

    #[test]
    fn draws_window_button_and_focused_text_field_components() {
        let mut pixels = [0; 80 * 80];
        let mut canvas = Canvas::new(&mut pixels, 80, 80, 80, PixelFormat::Rgb).unwrap();
        canvas.draw_window_frame(5, 5, 60, 50, b"Files");
        canvas.draw_button(12, 34, 52, 24, b"Open", false);
        canvas.draw_text_field(12, 64, 90, 20, b"Search", true);
        drop(canvas);

        assert_eq!(pixels[5 * 80 + 5], 0x0056_4332);
        assert_eq!(pixels[6 * 80 + 6], 0x004c_3726);
        assert_eq!(pixels[34 * 80 + 12], 0x00dc_a86f);
        assert_eq!(pixels[64 * 80 + 12], 0x00b2_c440);
    }
}
