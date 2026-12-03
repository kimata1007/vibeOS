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
        } else if state.viewer_open() {
            state.viewer_title()
        } else {
            b"File Manager".as_slice()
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
        } else if state.viewer_open() {
            canvas.fill_rect(
                window_x + 8,
                window_y + 30,
                panel_width.saturating_sub(16),
                panel_height.saturating_sub(38),
                [5, 10, 15],
            );
            for line_index in 0..11 {
                if let Some(line) = state.viewer_line(line_index) {
                    canvas.draw_text(
                        window_x + 16,
                        window_y + 42 + line_index as i32 * 18,
                        line,
                        [220, 232, 246],
                        1,
                    );
                }
            }
            if let Some((line, column)) = state.editor_cursor_position() {
                let cursor_x = window_x + 16 + column as i32 * 8;
                let cursor_y = window_y + 42 + line as i32 * 18;
                canvas.draw_line(
                    cursor_x,
                    cursor_y + 1,
                    cursor_x,
                    cursor_y + 14,
                    [96, 214, 188],
                );
            }
            canvas.draw_text(
                window_x + 16,
                window_y + panel_height as i32 - 16,
                if state.editor_open() {
                    b"F5 save  Esc viewer".as_slice()
                } else {
                    b"F2 edit  Up/Down scroll  Esc close".as_slice()
                },
                [130, 157, 183],
                1,
            );
        } else {
            let mut path_text = [0u8; 13 * 8 + 6];
            path_text[..5].copy_from_slice(b"ROOT/");
            let mut path_length = 5;
            for short_name in state.directory_path() {
                let entry = vibeos_kernel::desktop::DesktopFileEntry {
                    short_name: *short_name,
                    attributes: 0x10,
                    size: 0,
                };
                let mut name = [0; 13];
                let component = entry.format_name(&mut name);
                if path_length + component.len() > path_text.len() {
                    break;
                }
                path_text[path_length..path_length + component.len()].copy_from_slice(component);
                path_length += component.len();
            }
            canvas.draw_text(
                42 + offset_x,
                112 + offset_y,
                &path_text[..path_length],
                [230, 238, 248],
                1,
            );
            if !state.directory_path().is_empty() {
                canvas.draw_button(500 + offset_x, 108 + offset_y, 76, 24, b"Up", false);
            }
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
                b"Search root entries".as_slice()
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

            canvas.draw_text(42 + offset_x, 198 + offset_y, b"Name", [155, 177, 199], 1);
            canvas.draw_text(350 + offset_x, 198 + offset_y, b"Type", [155, 177, 199], 1);
            canvas.draw_text(450 + offset_x, 198 + offset_y, b"Size", [155, 177, 199], 1);
            canvas.draw_line(
                42 + offset_x,
                214 + offset_y,
                582 + offset_x,
                214 + offset_y,
                [64, 78, 96],
            );
            if state.file_count() == 0 {
                canvas.draw_text(
                    42 + offset_x,
                    226 + offset_y,
                    b"No FAT directory entries available",
                    [192, 205, 220],
                    1,
                );
            }
            for index in 0..state.file_count().min(7) {
                let Some(entry) = state.file_entry(index) else {
                    continue;
                };
                let row_y = 226 + offset_y + index as i32 * 20;
                let mut name = [0; 13];
                canvas.draw_text(
                    42 + offset_x,
                    row_y,
                    entry.format_name(&mut name),
                    [230, 238, 248],
                    1,
                );
                canvas.draw_text(
                    350 + offset_x,
                    row_y,
                    if entry.is_directory() {
                        b"Directory"
                    } else {
                        b"File"
                    },
                    [155, 177, 199],
                    1,
                );
                if !entry.is_directory() {
                    let mut size = [0; 10];
                    canvas.draw_text(
                        450 + offset_x,
                        row_y,
                        format_decimal(entry.size, &mut size),
                        [155, 177, 199],
                        1,
                    );
                }
            }
        }
    }
    let (cursor_x, cursor_y) = state.cursor();
    canvas.draw_pointer_cursor(cursor_x, cursor_y);
    true
}

fn format_decimal(mut value: u32, output: &mut [u8; 10]) -> &[u8] {
    let mut index = output.len();
    if value == 0 {
        output[index - 1] = b'0';
        return &output[index - 1..];
    }
    while value != 0 && index != 0 {
        index -= 1;
        output[index] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    &output[index..]
}
