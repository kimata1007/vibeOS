//! Direct drawing into the UEFI-provided, packed 32-bit framebuffer.
use vibeos_kernel::{Canvas, Framebuffer, PixelFormat};

/// # Safety
/// The framebuffer must be writable, identity-mapped, and owned exclusively by the kernel.
pub unsafe fn render(fb: Framebuffer) -> bool {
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

    let panel_width = width.saturating_sub(48).min(600);
    let panel_height = height.saturating_sub(100).min(300);
    canvas.draw_window_frame(24, 76, panel_width, panel_height, b"VibeOS File Manager");
    canvas.draw_text(42, 112, b"Framebuffer graphics", [230, 238, 248], 2);
    canvas.draw_text(
        42,
        134,
        b"2D primitives and 8x8 bitmap font",
        [155, 177, 199],
        1,
    );
    canvas.draw_button(42, 158, 118, 30, b"Open terminal", false);
    canvas.draw_text_field(174, 158, 230, 30, b"Search files", false);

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
    true
}

/// Redraw the desktop scene and overlay a clipped mouse pointer.
///
/// # Safety
/// The framebuffer must be writable, identity-mapped, and owned exclusively by the kernel.
pub unsafe fn render_with_pointer_cursor(fb: Framebuffer, x: i32, y: i32) -> bool {
    // SAFETY: forwarded from this function's caller.
    if !unsafe { render(fb) } {
        return false;
    }
    let format = if fb.format == 0 {
        PixelFormat::Rgb
    } else {
        PixelFormat::Bgr
    };
    let pixel_count = fb.size / core::mem::size_of::<u32>();
    // SAFETY: the caller guarantees exclusive writable access to the validated framebuffer.
    let pixels = unsafe { core::slice::from_raw_parts_mut(fb.base as *mut u32, pixel_count) };
    let Some(mut canvas) = Canvas::new(pixels, fb.width, fb.height, fb.stride, format) else {
        return false;
    };
    canvas.draw_pointer_cursor(x, y);
    true
}
