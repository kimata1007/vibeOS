//! Direct drawing into the UEFI-provided, packed 32-bit framebuffer.
use vibeos_kernel::{Canvas, Framebuffer, PixelFormat, desktop::DesktopState};

/// Draw the desktop's current widget and pointer state.
///
/// # Safety
/// The framebuffer must be writable, identity-mapped, and owned exclusively by the kernel.
pub unsafe fn render_desktop(fb: Framebuffer, state: &DesktopState) -> bool {
    if !fb.valid() {
        return false;
    }
    let format = if fb.format == 0 {
        PixelFormat::Rgb
    } else {
        PixelFormat::Bgr
    };
    let pixel_count = fb.size / core::mem::size_of::<u32>();
    // SAFETY: caller guarantees a writable framebuffer of fb.size bytes; valid() checks that
    // width, height, stride, and pixel format fit this range. The kernel is its only writer.
    let pixels = unsafe { core::slice::from_raw_parts_mut(fb.base as *mut u32, pixel_count) };
    let Some(mut canvas) = Canvas::new(pixels, fb.width, fb.height, fb.stride, format) else {
        return false;
    };

    let (width, height) = canvas.dimensions();
    canvas.clear([13, 20, 32]);
    canvas.fill_rect(0, 0, width, 48, [25, 37, 55]);
    canvas.fill_rect(0, 46, width, 2, [64, 196, 178]);
    canvas.draw_text(22, 14, b"VIBEOS DESKTOP", [241, 246, 252], 2);

    if state.window_open() {
        let panel_width = width.saturating_sub(48).min(600);
        let panel_height = height.saturating_sub(100).min(300);
        canvas.draw_window_frame(24, 76, panel_width, panel_height, b"VibeOS Desktop");
        canvas.draw_text(42, 112, b"Framebuffer graphics", [230, 238, 248], 2);
        canvas.draw_text(
            42,
            134,
            b"2D primitives and 8x8 bitmap font",
            [155, 177, 199],
            1,
        );
        canvas.draw_button(42, 158, 118, 30, b"Test button", state.button_pressed());
        let search_text = state.search_text();
        let placeholder = if search_text.is_empty() {
            b"Type to search".as_slice()
        } else {
            search_text
        };
        canvas.draw_text_field(174, 158, 230, 30, placeholder, state.search_focused());

        let tile_y = 204;
        let tile_width = 72;
        for (index, color) in [
            [64, 196, 178],
            [111, 168, 220],
            [240, 176, 95],
            [224, 107, 125],
        ]
        .iter()
        .enumerate()
        {
            let x = 42 + index as i32 * 86;
            canvas.fill_rect(x, tile_y, tile_width, 34, *color);
            canvas.stroke_rect(x, tile_y, tile_width, 34, [238, 244, 250]);
        }

        canvas.draw_line(42, 256, 246, 232, [64, 196, 178]);
        canvas.draw_line(42, 256, 246, 268, [111, 168, 220]);
        canvas.draw_line(42, 256, 246, 244, [240, 176, 95]);
        canvas.draw_text(
            42,
            294,
            b"Pixels | rectangles | clipped lines | text",
            [192, 205, 220],
            1,
        );
        canvas.draw_text(42, 326, state.status_text(), [64, 196, 178], 1);
    }
    let (cursor_x, cursor_y) = state.cursor();
    canvas.draw_pointer_cursor(cursor_x, cursor_y);
    true
}
