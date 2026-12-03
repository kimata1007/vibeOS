//! Initial x86-64 user syscall ABI and user-address range validation.

use crate::{
    KeyEvent, MousePacket,
    input::InputEvent,
    user_elf::{USER_IMAGE_MIN, USER_STACK_TOP},
};

pub const SYS_EXIT: u64 = 0;
pub const SYS_WRITE: u64 = 1;
pub const SYS_YIELD: u64 = 2;
pub const SYS_READ: u64 = 3;
pub const SYS_INPUT_EVENT: u64 = 4;
pub const MAX_WRITE_BYTES: usize = 4096;
pub const MAX_READ_BYTES: usize = 64;
pub const USER_INPUT_EVENT_SIZE: usize = 24;

/// Fixed x86-64 user ABI record returned by SYS_INPUT_EVENT.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UserInputEvent {
    pub kind: u32,
    pub code: u32,
    pub delta_x: i32,
    pub delta_y: i32,
    pub flags: u32,
    pub ascii: u32,
}

impl From<InputEvent> for UserInputEvent {
    fn from(event: InputEvent) -> Self {
        match event {
            InputEvent::Key(KeyEvent {
                code,
                pressed,
                extended,
                ascii,
            }) => Self {
                kind: 1,
                code: u32::from(code),
                delta_x: 0,
                delta_y: 0,
                flags: u32::from(pressed) | (u32::from(extended) << 1),
                ascii: u32::from(ascii.unwrap_or(0)),
            },
            InputEvent::Mouse(MousePacket {
                buttons,
                delta_x,
                delta_y,
                overflow,
            }) => Self {
                kind: 2,
                code: 0,
                delta_x: i32::from(delta_x),
                delta_y: i32::from(delta_y),
                flags: u32::from(buttons) | (u32::from(overflow) << 8),
                ascii: 0,
            },
        }
    }
}

impl UserInputEvent {
    /// Serialize the C-compatible record into the little-endian x86-64 ABI form.
    pub fn to_bytes(self) -> [u8; USER_INPUT_EVENT_SIZE] {
        let mut bytes = [0; USER_INPUT_EVENT_SIZE];
        for (index, value) in [
            self.kind,
            self.code,
            self.delta_x as u32,
            self.delta_y as u32,
            self.flags,
            self.ascii,
        ]
        .into_iter()
        .enumerate()
        {
            let offset = index * 4;
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UserRangeError {
    AddressOverflow,
    OutOfRange,
}

/// Validate that a byte range stays inside the reserved user address interval.
pub fn validate_user_range(address: u64, length: usize) -> Result<(), UserRangeError> {
    if length == 0 {
        return Ok(());
    }
    let end = address
        .checked_add(length as u64)
        .ok_or(UserRangeError::AddressOverflow)?;
    if address < USER_IMAGE_MIN || end > USER_STACK_TOP {
        return Err(UserRangeError::OutOfRange);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_READ_BYTES, USER_INPUT_EVENT_SIZE, UserInputEvent, UserRangeError, validate_user_range,
    };
    use crate::user_elf::{USER_IMAGE_MIN, USER_STACK_PAGE, USER_STACK_TOP};
    use crate::{KeyEvent, MousePacket, input::InputEvent};

    #[test]
    fn accepts_ranges_inside_user_image_and_stack_bounds() {
        assert_eq!(validate_user_range(USER_IMAGE_MIN, 1), Ok(()));
        assert_eq!(validate_user_range(USER_STACK_PAGE, 4096), Ok(()));
        assert_eq!(validate_user_range(USER_STACK_TOP - 1, 1), Ok(()));
    }

    #[test]
    fn rejects_out_of_range_and_overflowing_user_buffers() {
        assert_eq!(
            validate_user_range(USER_IMAGE_MIN - 1, 1),
            Err(UserRangeError::OutOfRange)
        );
        assert_eq!(
            validate_user_range(USER_STACK_TOP - 1, 2),
            Err(UserRangeError::OutOfRange)
        );
        assert_eq!(
            validate_user_range(u64::MAX - 3, 8),
            Err(UserRangeError::AddressOverflow)
        );
    }

    #[test]
    fn zero_length_write_does_not_dereference_a_pointer() {
        assert_eq!(validate_user_range(0, 0), Ok(()));
    }

    #[test]
    fn keyboard_read_is_bounded_and_zero_length_is_valid() {
        assert_eq!(MAX_READ_BYTES, 64);
        assert_eq!(validate_user_range(0, 0), Ok(()));
        assert_eq!(
            validate_user_range(USER_STACK_TOP - MAX_READ_BYTES as u64, MAX_READ_BYTES),
            Ok(())
        );
        assert_eq!(
            validate_user_range(USER_IMAGE_MIN - 1, 1),
            Err(UserRangeError::OutOfRange)
        );
    }

    #[test]
    fn keyboard_input_event_matches_fixed_user_abi() {
        let event = UserInputEvent::from(InputEvent::Key(KeyEvent {
            code: 0x1e,
            pressed: true,
            extended: false,
            ascii: Some(b'a'),
        }));
        assert_eq!(event.kind, 1);
        assert_eq!(event.code, 0x1e);
        assert_eq!(event.flags, 1);
        assert_eq!(event.ascii, u32::from(b'a'));
        assert_eq!(event.to_bytes().len(), USER_INPUT_EVENT_SIZE);
        assert_eq!(&event.to_bytes()[..4], &1u32.to_le_bytes());
    }

    #[test]
    fn mouse_input_event_preserves_signed_motion_and_buttons() {
        let event = UserInputEvent::from(InputEvent::Mouse(MousePacket {
            buttons: 0b101,
            delta_x: -7,
            delta_y: 12,
            overflow: true,
        }));
        assert_eq!(event.kind, 2);
        assert_eq!(event.delta_x, -7);
        assert_eq!(event.delta_y, 12);
        assert_eq!(event.flags, 0x105);
    }
}
