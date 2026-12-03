//! Small, fixed-layout desktop interaction state for the framebuffer demo.

use crate::input::InputEvent;

const WINDOW_X: i32 = 24;
const WINDOW_Y: i32 = 76;
const WINDOW_WIDTH: u32 = 600;
const WINDOW_HEIGHT: u32 = 300;
const WINDOW_TITLE_HEIGHT: u32 = 26;
const BUTTON_RECT: Rect = Rect::new(18, 82, 132, 30);
const SEARCH_RECT: Rect = Rect::new(150, 82, 230, 30);
const SEARCH_CAPACITY: usize = 32;
const STATUS_CAPACITY: usize = 32;
const TERMINAL_INPUT_CAPACITY: usize = 32;
const TERMINAL_OUTPUT_LINES: usize = 5;
const TERMINAL_OUTPUT_WIDTH: usize = 40;
const FILE_ENTRY_CAPACITY: usize = 16;
const DIRECTORY_PATH_CAPACITY: usize = 8;
const FILE_ROW_Y: i32 = 226;
const FILE_ROW_HEIGHT: i32 = 20;
const UP_BUTTON_RECT: Rect = Rect::new(500, 108, 76, 24);
const VIEWER_LINE_WIDTH: usize = 40;
const VIEWER_LINE_CAPACITY: usize = 16;
const VIEWER_VISIBLE_LINES: usize = 11;
const VIEWER_CONTENT_CAPACITY: usize = VIEWER_LINE_WIDTH * VIEWER_LINE_CAPACITY;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DesktopFileEntry {
    pub short_name: [u8; 11],
    pub attributes: u8,
    pub size: u32,
}

impl DesktopFileEntry {
    const EMPTY: Self = Self {
        short_name: [0; 11],
        attributes: 0,
        size: 0,
    };

    pub const fn is_directory(self) -> bool {
        self.attributes & 0x10 != 0
    }

    pub fn format_name(self, output: &mut [u8; 13]) -> &[u8] {
        let base_len = self.short_name[..8]
            .iter()
            .rposition(|byte| *byte != b' ')
            .map_or(0, |index| index + 1);
        let extension_len = self.short_name[8..]
            .iter()
            .rposition(|byte| *byte != b' ')
            .map_or(0, |index| index + 1);
        let mut length = 0;
        for byte in &self.short_name[..base_len] {
            output[length] = if byte.is_ascii_graphic() || *byte == b' ' {
                *byte
            } else {
                b'?'
            };
            length += 1;
        }
        if extension_len != 0 {
            output[length] = b'.';
            length += 1;
            for byte in &self.short_name[8..8 + extension_len] {
                output[length] = if byte.is_ascii_graphic() || *byte == b' ' {
                    *byte
                } else {
                    b'?'
                };
                length += 1;
            }
        }
        if self.is_directory() && length < output.len() {
            output[length] = b'/';
            length += 1;
        }
        &output[..length]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DesktopAction {
    None,
    Redraw,
    SearchChanged,
    TerminalOpened,
    TerminalChanged,
    TerminalSubmitted,
    TerminalClosed,
    SearchSubmitted,
    DirectoryRequested,
    ParentDirectoryRequested,
    FileRequested,
    ViewerClosed,
    ViewerScrolled,
    EditorStarted,
    EditorStopped,
    EditorChanged,
    SaveRequested,
    WindowClosed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Rect {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

impl Rect {
    const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn contains(self, x: i32, y: i32) -> bool {
        let x = i64::from(x);
        let y = i64::from(y);
        let left = i64::from(self.x);
        let top = i64::from(self.y);
        x >= left
            && y >= top
            && x < left + i64::from(self.width)
            && y < top + i64::from(self.height)
    }

    fn translated(self, delta_x: i32, delta_y: i32) -> Self {
        Self {
            x: self.x.saturating_add(delta_x),
            y: self.y.saturating_add(delta_y),
            ..self
        }
    }
}

pub struct DesktopState {
    width: u32,
    height: u32,
    cursor_x: i32,
    cursor_y: i32,
    mouse_buttons: u8,
    window_open: bool,
    terminal_open: bool,
    viewer_open: bool,
    window_x: i32,
    window_y: i32,
    dragging_window: bool,
    button_pressed: bool,
    search_focused: bool,
    search: [u8; SEARCH_CAPACITY],
    search_len: usize,
    status: [u8; STATUS_CAPACITY],
    status_len: usize,
    terminal_input: [u8; TERMINAL_INPUT_CAPACITY],
    terminal_input_len: usize,
    terminal_output: [[u8; TERMINAL_OUTPUT_WIDTH]; TERMINAL_OUTPUT_LINES],
    terminal_output_lengths: [usize; TERMINAL_OUTPUT_LINES],
    terminal_output_count: usize,
    files: [DesktopFileEntry; FILE_ENTRY_CAPACITY],
    file_count: usize,
    directory_path: [[u8; 11]; DIRECTORY_PATH_CAPACITY],
    directory_depth: usize,
    pressed_file: Option<usize>,
    up_pressed: bool,
    directory_request: Option<DesktopFileEntry>,
    file_request: Option<DesktopFileEntry>,
    viewer_title: [u8; 13],
    viewer_title_len: usize,
    viewer_file_name: [u8; 11],
    viewer_contents: [u8; VIEWER_CONTENT_CAPACITY],
    viewer_contents_len: usize,
    viewer_lines: [[u8; VIEWER_LINE_WIDTH]; VIEWER_LINE_CAPACITY],
    viewer_line_lengths: [usize; VIEWER_LINE_CAPACITY],
    viewer_line_count: usize,
    viewer_scroll: usize,
    editor_open: bool,
    editor_cursor: usize,
}

impl DesktopState {
    pub fn new(width: u32, height: u32) -> Self {
        let max_x = width.saturating_sub(1).min(i32::MAX as u32);
        let max_y = height.saturating_sub(1).min(i32::MAX as u32);
        Self {
            width,
            height,
            cursor_x: (width / 2).min(max_x) as i32,
            cursor_y: (height / 2).min(max_y) as i32,
            mouse_buttons: 0,
            window_open: true,
            terminal_open: false,
            viewer_open: false,
            window_x: WINDOW_X,
            window_y: WINDOW_Y,
            dragging_window: false,
            button_pressed: false,
            search_focused: false,
            search: [0; SEARCH_CAPACITY],
            search_len: 0,
            status: [0; STATUS_CAPACITY],
            status_len: 0,
            terminal_input: [0; TERMINAL_INPUT_CAPACITY],
            terminal_input_len: 0,
            terminal_output: [[0; TERMINAL_OUTPUT_WIDTH]; TERMINAL_OUTPUT_LINES],
            terminal_output_lengths: [0; TERMINAL_OUTPUT_LINES],
            terminal_output_count: 0,
            files: [DesktopFileEntry::EMPTY; FILE_ENTRY_CAPACITY],
            file_count: 0,
            directory_path: [[0; 11]; DIRECTORY_PATH_CAPACITY],
            directory_depth: 0,
            pressed_file: None,
            up_pressed: false,
            directory_request: None,
            file_request: None,
            viewer_title: [0; 13],
            viewer_title_len: 0,
            viewer_file_name: [0; 11],
            viewer_contents: [0; VIEWER_CONTENT_CAPACITY],
            viewer_contents_len: 0,
            viewer_lines: [[0; VIEWER_LINE_WIDTH]; VIEWER_LINE_CAPACITY],
            viewer_line_lengths: [0; VIEWER_LINE_CAPACITY],
            viewer_line_count: 0,
            viewer_scroll: 0,
            editor_open: false,
            editor_cursor: 0,
        }
    }

    pub const fn cursor(&self) -> (i32, i32) {
        (self.cursor_x, self.cursor_y)
    }

    pub const fn window_open(&self) -> bool {
        self.window_open
    }

    pub const fn window_position(&self) -> (i32, i32) {
        (self.window_x, self.window_y)
    }

    pub const fn terminal_open(&self) -> bool {
        self.terminal_open
    }

    pub const fn viewer_open(&self) -> bool {
        self.viewer_open
    }

    pub const fn editor_open(&self) -> bool {
        self.editor_open
    }

    pub const fn viewer_file_name(&self) -> [u8; 11] {
        self.viewer_file_name
    }

    pub fn editor_contents(&self) -> &[u8] {
        &self.viewer_contents[..self.viewer_contents_len]
    }

    pub fn editor_cursor_position(&self) -> Option<(usize, usize)> {
        if !self.editor_open {
            return None;
        }
        let (line, column) = self.editor_line_column();
        (line >= self.viewer_scroll && line < self.viewer_scroll + VIEWER_VISIBLE_LINES)
            .then_some((line - self.viewer_scroll, column))
    }

    pub fn viewer_title(&self) -> &[u8] {
        &self.viewer_title[..self.viewer_title_len]
    }

    pub fn viewer_line(&self, visible_index: usize) -> Option<&[u8]> {
        let line_index = self.viewer_scroll.checked_add(visible_index)?;
        if line_index >= self.viewer_line_count {
            return None;
        }
        Some(&self.viewer_lines[line_index][..self.viewer_line_lengths[line_index]])
    }

    pub fn requested_file(&mut self) -> Option<DesktopFileEntry> {
        self.file_request.take()
    }

    /// Store bounded printable text for the built-in viewer and editor.
    pub fn set_file_viewer(&mut self, entry: DesktopFileEntry, contents: &[u8]) -> bool {
        let Some((lines, lengths, line_count)) = parse_viewer_lines(contents) else {
            return false;
        };
        let mut title = [0; 13];
        let title_len = entry.format_name(&mut title).len();
        self.viewer_title = title;
        self.viewer_title_len = title_len;
        self.viewer_file_name = entry.short_name;
        self.viewer_contents.fill(0);
        self.viewer_contents[..contents.len()].copy_from_slice(contents);
        self.viewer_contents_len = contents.len();
        self.viewer_lines = lines;
        self.viewer_line_lengths = lengths;
        self.viewer_line_count = line_count;
        self.viewer_scroll = 0;
        self.viewer_open = true;
        self.editor_open = false;
        self.editor_cursor = contents.len();
        self.terminal_open = false;
        true
    }

    pub fn terminal_input(&self) -> &[u8] {
        &self.terminal_input[..self.terminal_input_len]
    }

    pub fn terminal_output_line(&self, index: usize) -> Option<&[u8]> {
        if index >= self.terminal_output_count {
            return None;
        }
        Some(&self.terminal_output[index][..self.terminal_output_lengths[index]])
    }

    pub const fn file_count(&self) -> usize {
        self.file_count
    }

    pub fn file_entry(&self, index: usize) -> Option<DesktopFileEntry> {
        (index < self.file_count).then_some(self.files[index])
    }

    pub fn add_file_entry(&mut self, short_name: [u8; 11], attributes: u8, size: u32) -> bool {
        if self.file_count == FILE_ENTRY_CAPACITY {
            return false;
        }
        self.files[self.file_count] = DesktopFileEntry {
            short_name,
            attributes,
            size,
        };
        self.file_count += 1;
        true
    }

    pub fn directory_path(&self) -> &[[u8; 11]] {
        &self.directory_path[..self.directory_depth]
    }

    pub fn requested_directory(&mut self) -> Option<DesktopFileEntry> {
        self.directory_request.take()
    }

    /// Replace the visible directory only after storage has loaded the requested path.
    pub fn set_directory(&mut self, path: &[[u8; 11]], entries: &[DesktopFileEntry]) -> bool {
        if path.len() > DIRECTORY_PATH_CAPACITY || entries.len() > FILE_ENTRY_CAPACITY {
            return false;
        }
        self.directory_path.fill([0; 11]);
        self.directory_path[..path.len()].copy_from_slice(path);
        self.directory_depth = path.len();
        self.files.fill(DesktopFileEntry::EMPTY);
        self.files[..entries.len()].copy_from_slice(entries);
        self.file_count = entries.len();
        true
    }

    pub const fn button_pressed(&self) -> bool {
        self.button_pressed
    }

    pub const fn search_focused(&self) -> bool {
        self.search_focused
    }

    pub fn search_text(&self) -> &[u8] {
        &self.search[..self.search_len]
    }

    pub fn status_text(&self) -> &[u8] {
        &self.status[..self.status_len]
    }

    /// Apply one key or mouse event and report whether the desktop needs repainting.
    pub fn handle_event(&mut self, event: InputEvent) -> DesktopAction {
        match event {
            InputEvent::Key(key) => self.handle_key(key),
            InputEvent::Mouse(packet) => self.handle_mouse(packet),
        }
    }

    fn handle_key(&mut self, key: crate::KeyEvent) -> DesktopAction {
        if !self.window_open || !key.pressed {
            return DesktopAction::None;
        }
        if self.viewer_open {
            if self.editor_open {
                return self.handle_editor_key(key);
            }
            match key.code {
                0x01 => {
                    self.viewer_open = false;
                    return DesktopAction::ViewerClosed;
                }
                0x3c => {
                    self.editor_open = true;
                    self.editor_cursor = self.viewer_contents_len;
                    self.keep_editor_cursor_visible();
                    return DesktopAction::EditorStarted;
                }
                0x48 if self.viewer_scroll != 0 => {
                    self.viewer_scroll -= 1;
                    return DesktopAction::ViewerScrolled;
                }
                0x50 if self.viewer_scroll + VIEWER_VISIBLE_LINES < self.viewer_line_count => {
                    self.viewer_scroll += 1;
                    return DesktopAction::ViewerScrolled;
                }
                _ => return DesktopAction::None,
            }
        }
        if self.terminal_open {
            return self.handle_terminal_key(key);
        }
        if !self.search_focused {
            return DesktopAction::None;
        }
        if key.code == 0x0e {
            if self.search_len == 0 {
                return DesktopAction::None;
            }
            self.search_len -= 1;
            return DesktopAction::SearchChanged;
        }
        if key.code == 0x1c {
            self.set_status(b"Search submitted");
            return DesktopAction::SearchSubmitted;
        }
        let Some(byte @ b' '..=b'~') = key.ascii else {
            return DesktopAction::None;
        };
        if self.search_len == SEARCH_CAPACITY {
            return DesktopAction::None;
        }
        self.search[self.search_len] = byte;
        self.search_len += 1;
        DesktopAction::SearchChanged
    }

    fn handle_editor_key(&mut self, key: crate::KeyEvent) -> DesktopAction {
        match key.code {
            0x01 => {
                self.editor_open = false;
                DesktopAction::EditorStopped
            }
            0x3f => DesktopAction::SaveRequested,
            0x0e => {
                if self.editor_cursor == 0 {
                    return DesktopAction::None;
                }
                let mut candidate = [0u8; VIEWER_CONTENT_CAPACITY];
                let new_len = self.viewer_contents_len - 1;
                candidate[..self.editor_cursor - 1]
                    .copy_from_slice(&self.viewer_contents[..self.editor_cursor - 1]);
                candidate[self.editor_cursor - 1..new_len].copy_from_slice(
                    &self.viewer_contents[self.editor_cursor..self.viewer_contents_len],
                );
                if self.replace_editor_contents(&candidate[..new_len]) {
                    self.editor_cursor -= 1;
                    self.keep_editor_cursor_visible();
                    DesktopAction::EditorChanged
                } else {
                    DesktopAction::None
                }
            }
            0x4b if self.editor_cursor != 0 => {
                self.editor_cursor -= 1;
                self.keep_editor_cursor_visible();
                DesktopAction::EditorChanged
            }
            0x4d if self.editor_cursor < self.viewer_contents_len => {
                self.editor_cursor += 1;
                self.keep_editor_cursor_visible();
                DesktopAction::EditorChanged
            }
            0x1c => self.insert_editor_byte(b'\n'),
            _ => match key.ascii {
                Some(byte @ b' '..=b'~') => self.insert_editor_byte(byte),
                _ => DesktopAction::None,
            },
        }
    }

    fn insert_editor_byte(&mut self, byte: u8) -> DesktopAction {
        if self.viewer_contents_len == VIEWER_CONTENT_CAPACITY {
            return DesktopAction::None;
        }
        let mut candidate = [0u8; VIEWER_CONTENT_CAPACITY];
        candidate[..self.editor_cursor]
            .copy_from_slice(&self.viewer_contents[..self.editor_cursor]);
        candidate[self.editor_cursor] = byte;
        let tail_length = self.viewer_contents_len - self.editor_cursor;
        candidate[self.editor_cursor + 1..self.editor_cursor + 1 + tail_length]
            .copy_from_slice(&self.viewer_contents[self.editor_cursor..self.viewer_contents_len]);
        if self.replace_editor_contents(&candidate[..self.viewer_contents_len + 1]) {
            self.editor_cursor += 1;
            self.keep_editor_cursor_visible();
            DesktopAction::EditorChanged
        } else {
            DesktopAction::None
        }
    }

    fn replace_editor_contents(&mut self, contents: &[u8]) -> bool {
        let Some((lines, lengths, line_count)) = parse_viewer_lines(contents) else {
            return false;
        };
        self.viewer_contents.fill(0);
        self.viewer_contents[..contents.len()].copy_from_slice(contents);
        self.viewer_contents_len = contents.len();
        self.viewer_lines = lines;
        self.viewer_line_lengths = lengths;
        self.viewer_line_count = line_count;
        self.viewer_scroll = self
            .viewer_scroll
            .min(line_count.saturating_sub(VIEWER_VISIBLE_LINES));
        true
    }

    fn editor_line_column(&self) -> (usize, usize) {
        let mut line = 0;
        let mut column = 0;
        for &byte in &self.viewer_contents[..self.editor_cursor] {
            if byte == b'\r' {
                continue;
            }
            if byte == b'\n' {
                line += 1;
                column = 0;
            } else {
                if column == VIEWER_LINE_WIDTH {
                    line += 1;
                    column = 0;
                }
                column += 1;
            }
        }
        (line, column)
    }

    fn keep_editor_cursor_visible(&mut self) {
        let (line, _) = self.editor_line_column();
        if line < self.viewer_scroll {
            self.viewer_scroll = line;
        } else if line >= self.viewer_scroll + VIEWER_VISIBLE_LINES {
            self.viewer_scroll = line + 1 - VIEWER_VISIBLE_LINES;
        }
    }

    fn handle_terminal_key(&mut self, key: crate::KeyEvent) -> DesktopAction {
        if key.code == 0x01 {
            self.terminal_open = false;
            self.terminal_input_len = 0;
            return DesktopAction::TerminalClosed;
        }
        if key.code == 0x0e {
            if self.terminal_input_len == 0 {
                return DesktopAction::None;
            }
            self.terminal_input_len -= 1;
            return DesktopAction::TerminalChanged;
        }
        if key.code == 0x1c {
            return self.submit_terminal_command();
        }
        let Some(byte @ b' '..=b'~') = key.ascii else {
            return DesktopAction::None;
        };
        if self.terminal_input_len == TERMINAL_INPUT_CAPACITY {
            return DesktopAction::None;
        }
        self.terminal_input[self.terminal_input_len] = byte;
        self.terminal_input_len += 1;
        DesktopAction::TerminalChanged
    }

    fn submit_terminal_command(&mut self) -> DesktopAction {
        let mut command_buffer = [0; TERMINAL_INPUT_CAPACITY];
        command_buffer[..self.terminal_input_len]
            .copy_from_slice(&self.terminal_input[..self.terminal_input_len]);
        let command = &command_buffer[..self.terminal_input_len];
        if command == b"exit" {
            self.terminal_open = false;
            self.terminal_input_len = 0;
            return DesktopAction::TerminalClosed;
        }
        if command == b"clear" {
            self.clear_terminal_output();
        } else if command == b"help" {
            self.push_terminal_output(b"Commands: help, clear");
            self.push_terminal_output(b"echo TEXT, exit");
        } else if let Some(message) = command.strip_prefix(b"echo ") {
            self.push_terminal_output(message);
        } else if !command.is_empty() {
            self.push_terminal_output(b"Command not found");
        }
        self.terminal_input_len = 0;
        DesktopAction::TerminalSubmitted
    }

    fn clear_terminal_output(&mut self) {
        self.terminal_output_count = 0;
        self.terminal_output_lengths.fill(0);
    }

    fn push_terminal_output(&mut self, line: &[u8]) {
        if self.terminal_output_count == TERMINAL_OUTPUT_LINES {
            self.terminal_output.copy_within(1.., 0);
            self.terminal_output_lengths.copy_within(1.., 0);
            self.terminal_output_count -= 1;
        }
        let index = self.terminal_output_count;
        let length = line.len().min(TERMINAL_OUTPUT_WIDTH);
        self.terminal_output[index][..length].copy_from_slice(&line[..length]);
        self.terminal_output_lengths[index] = length;
        self.terminal_output_count += 1;
    }

    fn open_terminal(&mut self) {
        self.terminal_open = true;
        self.terminal_input_len = 0;
        self.clear_terminal_output();
    }

    fn handle_mouse(&mut self, packet: crate::MousePacket) -> DesktopAction {
        let max_x = self.width.saturating_sub(1).min(i32::MAX as u32) as i64;
        let max_y = self.height.saturating_sub(1).min(i32::MAX as u32) as i64;
        let next_x = (i64::from(self.cursor_x) + i64::from(packet.delta_x)).clamp(0, max_x) as i32;
        let next_y = (i64::from(self.cursor_y) - i64::from(packet.delta_y)).clamp(0, max_y) as i32;
        let moved = next_x != self.cursor_x || next_y != self.cursor_y;
        self.cursor_x = next_x;
        self.cursor_y = next_y;

        let previous_left = self.mouse_buttons & 1 != 0;
        let next_left = packet.buttons & 1 != 0;
        self.mouse_buttons = packet.buttons;
        if self.dragging_window && previous_left {
            self.move_window(packet.delta_x, -i32::from(packet.delta_y));
        }
        if previous_left == next_left {
            return if moved || (self.dragging_window && previous_left) {
                DesktopAction::Redraw
            } else {
                DesktopAction::None
            };
        }
        if !self.window_open {
            return DesktopAction::Redraw;
        }

        if next_left {
            self.search_focused = !self.terminal_open
                && !self.viewer_open
                && self.search_rect().contains(self.cursor_x, self.cursor_y);
            self.button_pressed = !self.terminal_open
                && !self.viewer_open
                && self.button_rect().contains(self.cursor_x, self.cursor_y);
            self.pressed_file = if !self.terminal_open && !self.viewer_open {
                self.file_index_at(self.cursor_x, self.cursor_y)
            } else {
                None
            };
            self.up_pressed = !self.terminal_open
                && !self.viewer_open
                && self.directory_depth != 0
                && self.up_rect().contains(self.cursor_x, self.cursor_y);
            if self.close_rect().contains(self.cursor_x, self.cursor_y) {
                self.window_open = false;
                self.button_pressed = false;
                self.search_focused = false;
                return DesktopAction::WindowClosed;
            }
            self.dragging_window = self.title_rect().contains(self.cursor_x, self.cursor_y);
            if self.dragging_window {
                self.search_focused = false;
                self.button_pressed = false;
            }
            return DesktopAction::Redraw;
        }

        self.dragging_window = false;
        let clicked_file = self.pressed_file.take().and_then(|index| {
            (self.file_index_at(self.cursor_x, self.cursor_y) == Some(index))
                .then(|| self.file_entry(index))
                .flatten()
        });
        let clicked_up = self.up_pressed && self.up_rect().contains(self.cursor_x, self.cursor_y);
        self.up_pressed = false;
        let clicked_button =
            self.button_pressed && self.button_rect().contains(self.cursor_x, self.cursor_y);
        self.button_pressed = false;
        if clicked_up {
            return DesktopAction::ParentDirectoryRequested;
        }
        if let Some(entry) = clicked_file.filter(|entry| entry.is_directory()) {
            self.directory_request = Some(entry);
            return DesktopAction::DirectoryRequested;
        }
        if let Some(entry) = clicked_file {
            self.file_request = Some(entry);
            return DesktopAction::FileRequested;
        }
        if clicked_button {
            self.open_terminal();
            DesktopAction::TerminalOpened
        } else {
            DesktopAction::Redraw
        }
    }

    fn title_rect(&self) -> Rect {
        Rect::new(
            self.window_x,
            self.window_y,
            self.window_size().0.saturating_sub(20),
            WINDOW_TITLE_HEIGHT,
        )
    }

    fn button_rect(&self) -> Rect {
        BUTTON_RECT.translated(self.window_x, self.window_y)
    }

    fn search_rect(&self) -> Rect {
        SEARCH_RECT.translated(self.window_x, self.window_y)
    }

    fn close_rect(&self) -> Rect {
        let window_width = self.window_size().0;
        Rect::new(
            self.window_x
                .saturating_add(window_width.min(i32::MAX as u32) as i32 - 20),
            self.window_y.saturating_add(4),
            14,
            14,
        )
    }

    fn up_rect(&self) -> Rect {
        UP_BUTTON_RECT.translated(self.window_x - WINDOW_X, self.window_y - WINDOW_Y)
    }

    fn file_index_at(&self, x: i32, y: i32) -> Option<usize> {
        let local_x = x - self.window_x;
        let local_y = y - self.window_y;
        if !(32..590).contains(&local_x) || local_y < FILE_ROW_Y - WINDOW_Y {
            return None;
        }
        let index = ((local_y - (FILE_ROW_Y - WINDOW_Y)) / FILE_ROW_HEIGHT) as usize;
        (index < self.file_count.min(7)).then_some(index)
    }

    fn window_size(&self) -> (u32, u32) {
        (
            self.width.saturating_sub(48).min(WINDOW_WIDTH),
            self.height.saturating_sub(100).min(WINDOW_HEIGHT),
        )
    }

    fn move_window(&mut self, delta_x: i16, delta_y: i32) {
        let (window_width, window_height) = self.window_size();
        let max_x = self.width.saturating_sub(window_width).min(i32::MAX as u32) as i32;
        let max_y = self
            .height
            .saturating_sub(window_height)
            .min(i32::MAX as u32) as i32;
        let min_y = 48.min(max_y);
        self.window_x =
            (i64::from(self.window_x) + i64::from(delta_x)).clamp(0, i64::from(max_x)) as i32;
        self.window_y = (i64::from(self.window_y) + i64::from(delta_y))
            .clamp(i64::from(min_y), i64::from(max_y)) as i32;
    }

    fn set_status(&mut self, status: &[u8]) {
        self.status_len = status.len().min(STATUS_CAPACITY);
        self.status[..self.status_len].copy_from_slice(&status[..self.status_len]);
    }
}

fn parse_viewer_lines(
    contents: &[u8],
) -> Option<(
    [[u8; VIEWER_LINE_WIDTH]; VIEWER_LINE_CAPACITY],
    [usize; VIEWER_LINE_CAPACITY],
    usize,
)> {
    if contents.len() > VIEWER_CONTENT_CAPACITY {
        return None;
    }
    let mut lines = [[0u8; VIEWER_LINE_WIDTH]; VIEWER_LINE_CAPACITY];
    let mut lengths = [0usize; VIEWER_LINE_CAPACITY];
    let mut line_count = 1usize;
    for &byte in contents {
        if byte == b'\r' {
            continue;
        }
        if byte == b'\n' {
            if line_count == VIEWER_LINE_CAPACITY {
                return None;
            }
            line_count += 1;
            continue;
        }
        if !(byte == b'\t' || (b' '..=b'~').contains(&byte)) {
            return None;
        }
        if lengths[line_count - 1] == VIEWER_LINE_WIDTH {
            if line_count == VIEWER_LINE_CAPACITY {
                return None;
            }
            line_count += 1;
        }
        let line_index = line_count - 1;
        lines[line_index][lengths[line_index]] = if byte == b'\t' { b' ' } else { byte };
        lengths[line_index] += 1;
    }
    Some((lines, lengths, line_count))
}

#[cfg(test)]
mod tests {
    use super::{
        DesktopAction, DesktopFileEntry, DesktopState, FILE_ENTRY_CAPACITY, VIEWER_CONTENT_CAPACITY,
    };
    use crate::{KeyEvent, MousePacket, input::InputEvent};

    fn mouse(buttons: u8, delta_x: i16, delta_y: i16) -> InputEvent {
        InputEvent::Mouse(MousePacket {
            buttons,
            delta_x,
            delta_y,
            overflow: false,
        })
    }

    fn key(code: u8, pressed: bool, ascii: Option<u8>) -> InputEvent {
        InputEvent::Key(KeyEvent {
            code,
            pressed,
            extended: false,
            ascii,
        })
    }

    #[test]
    fn focuses_search_and_edits_bounded_text_with_keyboard_events() {
        let mut desktop = DesktopState::new(1280, 800);
        assert_eq!(desktop.cursor(), (640, 400));
        desktop.handle_event(mouse(0, -466, 232));
        assert_eq!(desktop.cursor(), (174, 168));
        desktop.handle_event(mouse(1, 0, 0));
        assert!(desktop.search_focused());
        desktop.handle_event(mouse(0, 0, 0));

        assert_eq!(
            desktop.handle_event(key(0x1e, true, Some(b'a'))),
            DesktopAction::SearchChanged
        );
        assert_eq!(desktop.search_text(), b"a");
        assert_eq!(
            desktop.handle_event(key(0x1e, false, None)),
            DesktopAction::None
        );
        assert_eq!(
            desktop.handle_event(key(0x0e, true, None)),
            DesktopAction::SearchChanged
        );
        assert!(desktop.search_text().is_empty());
        assert_eq!(
            desktop.handle_event(key(0x1c, true, None)),
            DesktopAction::SearchSubmitted
        );
        assert_eq!(desktop.status_text(), b"Search submitted");
    }

    #[test]
    fn button_requires_release_inside_and_window_close_stops_widget_input() {
        let mut desktop = DesktopState::new(1280, 800);
        desktop.handle_event(mouse(0, -540, 230));
        assert_eq!(desktop.cursor(), (100, 170));
        desktop.handle_event(mouse(1, 0, 0));
        assert!(desktop.button_pressed());
        assert_eq!(
            desktop.handle_event(mouse(0, 0, 0)),
            DesktopAction::TerminalOpened
        );
        assert!(!desktop.button_pressed());
        assert!(desktop.terminal_open());

        desktop.handle_event(mouse(0, 504, 86));
        assert_eq!(desktop.cursor(), (604, 84));
        assert_eq!(
            desktop.handle_event(mouse(1, 0, 0)),
            DesktopAction::WindowClosed
        );
        assert!(!desktop.window_open());
        assert_eq!(
            desktop.handle_event(key(0x1e, true, Some(b'x'))),
            DesktopAction::None
        );
    }

    #[test]
    fn terminal_button_opens_a_bounded_interactive_command_panel() {
        let mut desktop = DesktopState::new(1280, 800);
        desktop.handle_event(mouse(0, -540, 230));
        desktop.handle_event(mouse(1, 0, 0));
        assert_eq!(
            desktop.handle_event(mouse(0, 0, 0)),
            DesktopAction::TerminalOpened
        );
        assert!(desktop.terminal_open());

        for byte in b"echo hellp" {
            desktop.handle_event(key(0x1e, true, Some(*byte)));
        }
        assert_eq!(desktop.terminal_input(), b"echo hellp");
        desktop.handle_event(key(0x0e, true, None));
        desktop.handle_event(key(0x1e, true, Some(b'o')));
        assert_eq!(desktop.terminal_input(), b"echo hello");
        assert_eq!(
            desktop.handle_event(key(0x1c, true, None)),
            DesktopAction::TerminalSubmitted
        );
        assert!(desktop.terminal_input().is_empty());
        assert_eq!(desktop.terminal_output_line(0), Some(b"hello".as_slice()));

        for byte in b"help" {
            desktop.handle_event(key(0x1e, true, Some(*byte)));
        }
        desktop.handle_event(key(0x1c, true, None));
        assert_eq!(desktop.terminal_output_line(0), Some(b"hello".as_slice()));
        assert_eq!(
            desktop.terminal_output_line(1),
            Some(b"Commands: help, clear".as_slice())
        );
        assert_eq!(
            desktop.terminal_output_line(2),
            Some(b"echo TEXT, exit".as_slice())
        );

        for byte in b"clear" {
            desktop.handle_event(key(0x1e, true, Some(*byte)));
        }
        desktop.handle_event(key(0x1c, true, None));
        assert_eq!(desktop.terminal_output_line(0), None);
        for byte in b"exit" {
            desktop.handle_event(key(0x1e, true, Some(*byte)));
        }
        assert_eq!(
            desktop.handle_event(key(0x1c, true, None)),
            DesktopAction::TerminalClosed
        );
        assert!(!desktop.terminal_open());
    }

    #[test]
    fn terminal_input_and_output_keep_fixed_capacities() {
        let mut desktop = DesktopState::new(1280, 800);
        desktop.handle_event(mouse(0, -540, 230));
        desktop.handle_event(mouse(1, 0, 0));
        desktop.handle_event(mouse(0, 0, 0));
        for byte in [b'a'; 40] {
            desktop.handle_event(key(0x1e, true, Some(byte)));
        }
        assert_eq!(desktop.terminal_input().len(), 32);
        desktop.handle_event(key(0x1c, true, None));
        assert_eq!(
            desktop.terminal_output_line(0),
            Some(b"Command not found".as_slice())
        );

        for command in [
            b"echo one".as_slice(),
            b"echo two",
            b"echo three",
            b"echo four",
            b"echo five",
            b"echo six",
        ] {
            for byte in command {
                desktop.handle_event(key(0x1e, true, Some(*byte)));
            }
            desktop.handle_event(key(0x1c, true, None));
        }
        assert_eq!(desktop.terminal_output_line(0), Some(b"two".as_slice()));
        assert_eq!(desktop.terminal_output_line(4), Some(b"six".as_slice()));
        assert_eq!(desktop.terminal_output_line(5), None);
    }

    #[test]
    fn file_manager_keeps_a_bounded_copy_of_short_directory_entries() {
        let mut desktop = DesktopState::new(1280, 800);
        assert!(desktop.add_file_entry(*b"EFI        ", 0x10, 0));
        assert!(desktop.add_file_entry(*b"README  TXT", 0x20, 1234));
        assert_eq!(desktop.file_count(), 2);
        let directory = desktop.file_entry(0).unwrap();
        assert!(directory.is_directory());
        assert_eq!(directory.short_name, *b"EFI        ");
        let mut display_name = [0; 13];
        assert_eq!(directory.format_name(&mut display_name), b"EFI/");
        let file = desktop.file_entry(1).unwrap();
        assert!(!file.is_directory());
        assert_eq!(file.size, 1234);
        assert_eq!(file.format_name(&mut display_name), b"README.TXT");
        assert_eq!(desktop.file_entry(2), None);

        for _ in 2..FILE_ENTRY_CAPACITY {
            assert!(desktop.add_file_entry(*b"ITEM    TXT", 0x20, 0));
        }
        assert!(!desktop.add_file_entry(*b"EXTRA   TXT", 0x20, 0));
        assert_eq!(desktop.file_count(), FILE_ENTRY_CAPACITY);
    }

    #[test]
    fn file_manager_requests_directory_open_and_parent_navigation_on_click_release() {
        let mut desktop = DesktopState::new(1280, 800);
        desktop.set_directory(
            &[],
            &[DesktopFileEntry {
                short_name: *b"EFI        ",
                attributes: 0x10,
                size: 0,
            }],
        );
        desktop.handle_event(mouse(0, -540, 174));
        assert_eq!(desktop.cursor(), (100, 226));
        desktop.handle_event(mouse(1, 0, 0));
        assert_eq!(
            desktop.handle_event(mouse(0, 0, 0)),
            DesktopAction::DirectoryRequested
        );
        let requested = desktop.requested_directory().unwrap();
        assert_eq!(requested.short_name, *b"EFI        ");
        assert!(desktop.set_directory(
            &[*b"EFI        "],
            &[DesktopFileEntry {
                short_name: *b"BOOT       ",
                attributes: 0x10,
                size: 0,
            }],
        ));
        assert_eq!(desktop.directory_path(), &[*b"EFI        "]);
        assert_eq!(desktop.file_entry(0).unwrap().short_name, *b"BOOT       ");

        desktop.handle_event(mouse(0, 420, 106));
        assert_eq!(desktop.cursor(), (520, 120));
        desktop.handle_event(mouse(1, 0, 0));
        assert_eq!(
            desktop.handle_event(mouse(0, 0, 0)),
            DesktopAction::ParentDirectoryRequested
        );
    }

    #[test]
    fn file_manager_does_not_open_a_directory_when_release_is_outside_the_row() {
        let mut desktop = DesktopState::new(1280, 800);
        desktop.add_file_entry(*b"EFI        ", 0x10, 0);
        desktop.handle_event(mouse(0, -540, 174));
        desktop.handle_event(mouse(1, 0, 0));
        assert_eq!(
            desktop.handle_event(mouse(0, 800, 0)),
            DesktopAction::Redraw
        );
        assert_eq!(desktop.requested_directory(), None);
    }

    #[test]
    fn directory_replacement_rejects_excess_depth_without_losing_current_listing() {
        let mut desktop = DesktopState::new(1280, 800);
        let existing = [DesktopFileEntry {
            short_name: *b"KEEP    TXT",
            attributes: 0x20,
            size: 4,
        }];
        assert!(desktop.set_directory(&[], &existing));
        let too_deep = [*b"DIR        "; 9];
        assert!(!desktop.set_directory(&too_deep, &[]));
        assert!(desktop.directory_path().is_empty());
        assert_eq!(desktop.file_entry(0), Some(existing[0]));
    }

    #[test]
    fn file_manager_requests_regular_files_and_opens_bounded_text_viewer() {
        let mut desktop = DesktopState::new(1280, 800);
        desktop.add_file_entry(*b"README  TXT", 0x20, 12);
        desktop.handle_event(mouse(0, -540, 174));
        desktop.handle_event(mouse(1, 0, 0));
        assert_eq!(
            desktop.handle_event(mouse(0, 0, 0)),
            DesktopAction::FileRequested
        );
        let file = desktop.requested_file().unwrap();
        assert_eq!(file.short_name, *b"README  TXT");
        assert!(desktop.set_file_viewer(file, b"first line\r\nsecond line"));
        assert!(desktop.viewer_open());
        assert_eq!(desktop.viewer_title(), b"README.TXT");
        assert_eq!(desktop.viewer_line(0), Some(b"first line".as_slice()));
        assert_eq!(desktop.viewer_line(1), Some(b"second line".as_slice()));
        assert_eq!(
            desktop.handle_event(key(0x01, true, None)),
            DesktopAction::ViewerClosed
        );
        assert!(!desktop.viewer_open());
    }

    #[test]
    fn text_viewer_scrolls_and_rejects_binary_or_excessive_contents_atomically() {
        let mut desktop = DesktopState::new(1280, 800);
        let file = DesktopFileEntry {
            short_name: *b"README  TXT",
            attributes: 0x20,
            size: 0,
        };
        let text = b"line 00\nline 01\nline 02\nline 03\nline 04\nline 05\nline 06\nline 07\nline 08\nline 09\nline 10\nline 11\nline 12";
        assert!(desktop.set_file_viewer(file, text));
        assert_eq!(desktop.viewer_line(10), Some(b"line 10".as_slice()));
        assert_eq!(
            desktop.handle_event(key(0x50, true, None)),
            DesktopAction::ViewerScrolled
        );
        assert_eq!(desktop.viewer_line(0), Some(b"line 01".as_slice()));
        assert!(!desktop.set_file_viewer(file, b"binary\0data"));
        let too_many_lines = b"0\n1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16";
        assert!(!desktop.set_file_viewer(file, too_many_lines));
        assert!(desktop.viewer_open());
        assert_eq!(desktop.viewer_line(0), Some(b"line 01".as_slice()));
    }

    #[test]
    fn text_editor_edits_bounded_ascii_and_requests_save() {
        let mut desktop = DesktopState::new(1280, 800);
        let file = DesktopFileEntry {
            short_name: *b"README  TXT",
            attributes: 0x20,
            size: 4,
        };
        assert!(desktop.set_file_viewer(file, b"read"));
        assert_eq!(
            desktop.handle_event(key(0x3c, true, None)),
            DesktopAction::EditorStarted
        );
        assert!(desktop.editor_open());
        assert_eq!(desktop.editor_cursor_position(), Some((0, 4)));
        desktop.handle_event(key(0x4b, true, None));
        assert_eq!(
            desktop.handle_event(key(0x2d, true, Some(b'a'))),
            DesktopAction::EditorChanged
        );
        assert_eq!(desktop.editor_contents(), b"reaad");
        desktop.handle_event(key(0x1c, true, None));
        for byte in b"done" {
            desktop.handle_event(key(0x20, true, Some(*byte)));
        }
        assert_eq!(desktop.editor_contents(), b"reaa\ndoned");
        assert_eq!(desktop.editor_cursor_position(), Some((1, 4)));
        assert_eq!(
            desktop.handle_event(key(0x3f, true, None)),
            DesktopAction::SaveRequested
        );
        assert_eq!(
            desktop.handle_event(key(0x01, true, None)),
            DesktopAction::EditorStopped
        );
        assert!(desktop.viewer_open());
        assert!(!desktop.editor_open());
    }

    #[test]
    fn text_editor_rejects_contents_beyond_the_fixed_buffer() {
        let mut desktop = DesktopState::new(1280, 800);
        let file = DesktopFileEntry {
            short_name: *b"README  TXT",
            attributes: 0x20,
            size: 0,
        };
        assert!(desktop.set_file_viewer(file, &[b'a'; VIEWER_CONTENT_CAPACITY]));
        desktop.handle_event(key(0x3c, true, None));
        assert_eq!(
            desktop.handle_event(key(0x2d, true, Some(b'b'))),
            DesktopAction::None
        );
        assert_eq!(desktop.editor_contents().len(), VIEWER_CONTENT_CAPACITY);
    }

    #[test]
    fn mouse_motion_and_coordinates_are_clamped_to_the_framebuffer() {
        let mut desktop = DesktopState::new(80, 60);
        assert_eq!(
            desktop.handle_event(mouse(0, i16::MAX, i16::MIN)),
            DesktopAction::Redraw
        );
        assert_eq!(desktop.cursor(), (79, 59));
        assert_eq!(desktop.handle_event(mouse(0, 0, 0)), DesktopAction::None);
    }

    #[test]
    fn title_bar_drag_moves_the_window_and_its_search_hit_target() {
        let mut desktop = DesktopState::new(1280, 800);
        desktop.handle_event(mouse(0, -540, 312));
        assert_eq!(desktop.cursor(), (100, 88));
        desktop.handle_event(mouse(1, 0, 0));
        assert_eq!(
            desktop.handle_event(mouse(1, 30, -20)),
            DesktopAction::Redraw
        );
        assert_eq!(desktop.window_position(), (54, 96));
        desktop.handle_event(mouse(0, 0, 0));

        desktop.handle_event(mouse(0, 90, -70));
        assert_eq!(desktop.cursor(), (220, 178));
        desktop.handle_event(mouse(1, 0, 0));
        assert!(desktop.search_focused());
    }

    #[test]
    fn title_bar_drag_keeps_the_window_inside_the_visible_desktop() {
        let mut desktop = DesktopState::new(1280, 800);
        desktop.handle_event(mouse(0, -540, 312));
        desktop.handle_event(mouse(1, 0, 0));
        desktop.handle_event(mouse(1, -120, 100));
        assert_eq!(desktop.window_position(), (0, 48));
        desktop.handle_event(mouse(1, i16::MAX, i16::MIN));
        assert_eq!(desktop.window_position(), (680, 500));
        desktop.handle_event(mouse(0, 0, 0));
    }
}
