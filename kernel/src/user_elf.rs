//! Bounded parser for statically linked x86-64 user ELF executables.

const PAGE_SIZE: u64 = 4096;
pub const USER_IMAGE_MIN: u64 = 0x4000_0000;
pub const USER_IMAGE_LIMIT: u64 = 0x5000_0000;
const ELF_HEADER_SIZE: usize = 64;
const PROGRAM_HEADER_SIZE: usize = 56;
const MAX_PROGRAM_HEADERS: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ElfLoadSegment {
    pub flags: u32,
    pub file_offset: usize,
    pub virtual_address: u64,
    pub file_size: usize,
    pub memory_size: usize,
}

impl ElfLoadSegment {
    const EMPTY: Self = Self {
        flags: 0,
        file_offset: 0,
        virtual_address: 0,
        file_size: 0,
        memory_size: 0,
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UserElfImage {
    pub entry: u64,
    pub segments: [ElfLoadSegment; MAX_PROGRAM_HEADERS],
    pub segment_count: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UserElfError {
    InvalidHeader,
    UnsupportedFormat,
    InvalidProgramHeader,
    UnsupportedProgramHeader,
    NoLoadSegments,
    InvalidEntry,
    OverlappingSegments,
}

/// Validate a restricted static ELF64 executable for the VibeOS user address range.
pub fn parse_user_elf(bytes: &[u8]) -> Result<UserElfImage, UserElfError> {
    if bytes.get(..7) != Some(b"\x7fELF\x02\x01\x01") {
        return Err(UserElfError::UnsupportedFormat);
    }
    if read_u16(bytes, 16) != Some(2)
        || read_u16(bytes, 18) != Some(62)
        || read_u32(bytes, 20) != Some(1)
    {
        return Err(UserElfError::UnsupportedFormat);
    }
    if read_u16(bytes, 52) != Some(ELF_HEADER_SIZE as u16)
        || read_u16(bytes, 54) != Some(PROGRAM_HEADER_SIZE as u16)
    {
        return Err(UserElfError::InvalidHeader);
    }

    let entry = read_u64(bytes, 24).ok_or(UserElfError::InvalidHeader)?;
    let program_offset = usize::try_from(read_u64(bytes, 32).ok_or(UserElfError::InvalidHeader)?)
        .map_err(|_| UserElfError::InvalidHeader)?;
    let program_count = usize::from(read_u16(bytes, 56).ok_or(UserElfError::InvalidHeader)?);
    let table_size = program_count
        .checked_mul(PROGRAM_HEADER_SIZE)
        .ok_or(UserElfError::InvalidHeader)?;
    let table_end = program_offset
        .checked_add(table_size)
        .ok_or(UserElfError::InvalidHeader)?;
    if program_count == 0
        || program_count > MAX_PROGRAM_HEADERS
        || program_offset < ELF_HEADER_SIZE
        || table_end > bytes.len()
    {
        return Err(UserElfError::InvalidHeader);
    }

    let mut image = UserElfImage {
        entry,
        segments: [ElfLoadSegment::EMPTY; MAX_PROGRAM_HEADERS],
        segment_count: 0,
    };
    let mut entry_is_executable = false;
    for index in 0..program_count {
        let header = program_offset + index * PROGRAM_HEADER_SIZE;
        let kind = read_u32(bytes, header).ok_or(UserElfError::InvalidProgramHeader)?;
        if matches!(kind, 2 | 3 | 7) {
            return Err(UserElfError::UnsupportedProgramHeader);
        }
        if kind != 1 {
            continue;
        }

        let flags = read_u32(bytes, header + 4).ok_or(UserElfError::InvalidProgramHeader)?;
        let file_offset =
            usize::try_from(read_u64(bytes, header + 8).ok_or(UserElfError::InvalidProgramHeader)?)
                .map_err(|_| UserElfError::InvalidProgramHeader)?;
        let virtual_address =
            read_u64(bytes, header + 16).ok_or(UserElfError::InvalidProgramHeader)?;
        let file_size = usize::try_from(
            read_u64(bytes, header + 32).ok_or(UserElfError::InvalidProgramHeader)?,
        )
        .map_err(|_| UserElfError::InvalidProgramHeader)?;
        let memory_size = usize::try_from(
            read_u64(bytes, header + 40).ok_or(UserElfError::InvalidProgramHeader)?,
        )
        .map_err(|_| UserElfError::InvalidProgramHeader)?;
        let alignment = read_u64(bytes, header + 48).ok_or(UserElfError::InvalidProgramHeader)?;
        let end = virtual_address
            .checked_add(memory_size as u64)
            .ok_or(UserElfError::InvalidProgramHeader)?;
        let file_end = file_offset
            .checked_add(file_size)
            .ok_or(UserElfError::InvalidProgramHeader)?;

        if flags & !0x7 != 0
            || flags & 0x4 == 0
            || file_size > memory_size
            || memory_size == 0
            || virtual_address < USER_IMAGE_MIN
            || end > USER_IMAGE_LIMIT
            || file_end > bytes.len()
            || (alignment > 1
                && (!alignment.is_power_of_two()
                    || virtual_address % alignment != file_offset as u64 % alignment))
        {
            return Err(UserElfError::InvalidProgramHeader);
        }

        let page_start = virtual_address & !(PAGE_SIZE - 1);
        let page_end = end
            .checked_add(PAGE_SIZE - 1)
            .ok_or(UserElfError::InvalidProgramHeader)?
            & !(PAGE_SIZE - 1);
        for previous in &image.segments[..image.segment_count] {
            let previous_start = previous.virtual_address & !(PAGE_SIZE - 1);
            let previous_end = previous
                .virtual_address
                .checked_add(previous.memory_size as u64)
                .and_then(|value| value.checked_add(PAGE_SIZE - 1))
                .ok_or(UserElfError::InvalidProgramHeader)?
                & !(PAGE_SIZE - 1);
            if page_start < previous_end && previous_start < page_end {
                return Err(UserElfError::OverlappingSegments);
            }
        }

        if flags & 0x1 != 0
            && entry >= virtual_address
            && entry < virtual_address + file_size as u64
        {
            entry_is_executable = true;
        }
        image.segments[image.segment_count] = ElfLoadSegment {
            flags,
            file_offset,
            virtual_address,
            file_size,
            memory_size,
        };
        image.segment_count += 1;
    }

    if image.segment_count == 0 {
        return Err(UserElfError::NoLoadSegments);
    }
    if !entry_is_executable {
        return Err(UserElfError::InvalidEntry);
    }
    Ok(image)
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        bytes.get(offset..offset.checked_add(8)?)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::{ElfLoadSegment, USER_IMAGE_LIMIT, USER_IMAGE_MIN, UserElfError, parse_user_elf};

    const ELF_SIZE: usize = 12 * 1024;
    const PH0: usize = 64;
    const PH1: usize = PH0 + 56;

    fn put16(bytes: &mut [u8], offset: usize, value: u16) {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put64(bytes: &mut [u8], offset: usize, value: u64) {
        bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn valid_elf() -> [u8; ELF_SIZE] {
        let mut bytes = [0u8; ELF_SIZE];
        bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        put16(&mut bytes, 16, 2);
        put16(&mut bytes, 18, 62);
        put32(&mut bytes, 20, 1);
        put64(&mut bytes, 24, USER_IMAGE_MIN);
        put64(&mut bytes, 32, 64);
        put16(&mut bytes, 52, 64);
        put16(&mut bytes, 54, 56);
        put16(&mut bytes, 56, 2);
        for (header, offset, address, flags) in [
            (PH0, 4096u64, USER_IMAGE_MIN, 5u32),
            (PH1, 8192u64, USER_IMAGE_MIN + 4096, 6u32),
        ] {
            put32(&mut bytes, header, 1);
            put32(&mut bytes, header + 4, flags);
            put64(&mut bytes, header + 8, offset);
            put64(&mut bytes, header + 16, address);
            put64(&mut bytes, header + 24, address);
            put64(&mut bytes, header + 32, 16);
            put64(&mut bytes, header + 40, 4096);
            put64(&mut bytes, header + 48, 4096);
        }
        bytes[4096..4112].copy_from_slice(b"user-code-tests!");
        bytes[8192..8208].copy_from_slice(b"user-data-tests!");
        bytes
    }

    #[test]
    fn parses_static_x86_64_load_segments_and_entry() {
        let bytes = valid_elf();
        let image = parse_user_elf(&bytes).unwrap();
        assert_eq!(image.entry, USER_IMAGE_MIN);
        assert_eq!(image.segment_count, 2);
        assert_eq!(
            image.segments[0],
            ElfLoadSegment {
                flags: 5,
                file_offset: 4096,
                virtual_address: USER_IMAGE_MIN,
                file_size: 16,
                memory_size: 4096,
            }
        );
    }

    #[test]
    fn rejects_wrong_architecture_truncated_headers_and_tables() {
        let mut bytes = valid_elf();
        put16(&mut bytes, 18, 3);
        assert_eq!(parse_user_elf(&bytes), Err(UserElfError::UnsupportedFormat));

        let mut bytes = valid_elf();
        put64(&mut bytes, 32, u64::MAX);
        assert_eq!(parse_user_elf(&bytes), Err(UserElfError::InvalidHeader));
        assert_eq!(
            parse_user_elf(&bytes[..63]),
            Err(UserElfError::InvalidHeader)
        );
    }

    #[test]
    fn rejects_bad_load_ranges_overlaps_and_out_of_file_data() {
        let mut bytes = valid_elf();
        put64(&mut bytes, PH0 + 32, 4097);
        assert_eq!(
            parse_user_elf(&bytes),
            Err(UserElfError::InvalidProgramHeader)
        );

        let mut bytes = valid_elf();
        put64(&mut bytes, PH1 + 16, USER_IMAGE_MIN);
        assert_eq!(
            parse_user_elf(&bytes),
            Err(UserElfError::OverlappingSegments)
        );

        let mut bytes = valid_elf();
        put64(&mut bytes, PH1 + 8, ELF_SIZE as u64);
        assert_eq!(
            parse_user_elf(&bytes),
            Err(UserElfError::InvalidProgramHeader)
        );

        let mut bytes = valid_elf();
        put64(&mut bytes, PH1 + 16, USER_IMAGE_LIMIT);
        assert_eq!(
            parse_user_elf(&bytes),
            Err(UserElfError::InvalidProgramHeader)
        );
    }

    #[test]
    fn requires_entry_in_executable_load_segment_and_rejects_dynamic_linking() {
        let mut bytes = valid_elf();
        put64(&mut bytes, 24, USER_IMAGE_MIN + 4096);
        assert_eq!(parse_user_elf(&bytes), Err(UserElfError::InvalidEntry));

        let mut bytes = valid_elf();
        put32(&mut bytes, PH1, 2);
        assert_eq!(
            parse_user_elf(&bytes),
            Err(UserElfError::UnsupportedProgramHeader)
        );
    }
}
