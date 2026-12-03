//! Initial x86-64 user syscall ABI and user-address range validation.

use crate::user_elf::{USER_IMAGE_MIN, USER_STACK_TOP};

pub const SYS_EXIT: u64 = 0;
pub const SYS_WRITE: u64 = 1;
pub const SYS_YIELD: u64 = 2;
pub const SYS_READ: u64 = 3;
pub const MAX_WRITE_BYTES: usize = 4096;
pub const MAX_READ_BYTES: usize = 64;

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
    use super::{MAX_READ_BYTES, UserRangeError, validate_user_range};
    use crate::user_elf::{USER_IMAGE_MIN, USER_STACK_PAGE, USER_STACK_TOP};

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
}
