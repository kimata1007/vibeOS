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
        let (window_x, window_y) = state.window_position();
        let offset_x = window_x - 24;
        let offset_y = window_y - 76;
        let title = if state.terminal_open() {
            b"Terminal".as_slice()
        } else {
            b"VibeOS Desktop".as_slice()
        };
        canvas.draw_window_frame(window_x, window_y, panel_width, panel_height, title);
        if state.terminal_open() {
            canvas.fill_rect(
                window_x + 8,
                window_y + 30,
                panel_width.saturating_sub(16),
                panel_height.saturating_sub(38),
                [5, 10, 15],
            );
            for line_index in 0..5 {
                if let Some(line) = state.terminal_output_line(line_index) {
                    canvas.draw_text(
                        window_x + 16,
                        window_y + 42 + line_index as i32 * 18,
                        line,
                        [166, 232, 191],
                        1,
                    );
                }
            }
            let input_y = window_y + panel_height as i32 - 28;
            canvas.draw_text(window_x + 16, input_y, b">", [64, 196, 178], 1);
            canvas.draw_text(
                window_x + 30,
                input_y,
                state.terminal_input(),
                [241, 246, 252],
                1,
            );
        } else {
            canvas.draw_text(
                42 + offset_x,
                112 + offset_y,
                b"Framebuffer graphics",
                [230, 238, 248],
                2,
            );
            canvas.draw_text(
                42 + offset_x,
                134 + offset_y,
                b"2D primitives and 8x8 bitmap font",
                [155, 177, 199],
                1,
            );
            canvas.draw_button(
                42 + offset_x,
                158 + offset_y,
                132,
                30,
                b"Open Terminal",
                state.button_pressed(),
            );
            let search_text = state.search_text();
            let placeholder = if search_text.is_empty() {
                b"Type to search".as_slice()
            } else {
                search_text
            };
            canvas.draw_text_field(
                174 + offset_x,
                158 + offset_y,
                230,
                30,
                placeholder,
                state.search_focused(),
            );

            let tile_y = 204 + offset_y;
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
                let x = 42 + offset_x + index as i32 * 86;
                canvas.fill_rect(x, tile_y, tile_width, 34, *color);
                canvas.stroke_rect(x, tile_y, tile_width, 34, [238, 244, 250]);
            }

            canvas.draw_line(
                42 + offset_x,
                256 + offset_y,
                246 + offset_x,
                232 + offset_y,
                [64, 196, 178],
            );
            canvas.draw_line(
                42 + offset_x,
                256 + offset_y,
                246 + offset_x,
                268 + offset_y,
                [111, 168, 220],
            );
            canvas.draw_line(
                42 + offset_x,
                256 + offset_y,
                246 + offset_x,
                244 + offset_y,
                [240, 176, 95],
            );
            canvas.draw_text(
                42 + offset_x,
                294 + offset_y,
                b"Pixels | rectangles | clipped lines | text",
                [192, 205, 220],
                1,
            );
            canvas.draw_text(
                42 + offset_x,
                326 + offset_y,
                state.status_text(),
                [64, 196, 178],
                1,
            );
        }
    }
    let (cursor_x, cursor_y) = state.cursor();
    canvas.draw_pointer_cursor(cursor_x, cursor_y);
    true
}
