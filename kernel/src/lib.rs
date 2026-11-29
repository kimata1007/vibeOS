#![no_std]

//! Shared boot handoff ABI. Addresses remain valid while loader memory is reserved.
mod heap;

pub use heap::{HeapInitError, LockedHeap};

/// Compute the nearest integral divisor for the legacy 1.193182 MHz PIT clock.
pub fn pit_divisor_for_frequency(frequency_hz: u32) -> Option<u16> {
    const PIT_INPUT_HZ: u32 = 1_193_182;
    if frequency_hz == 0 || frequency_hz > PIT_INPUT_HZ {
        return None;
    }
    let divisor = (PIT_INPUT_HZ + frequency_hz / 2) / frequency_hz;
    u16::try_from(divisor).ok()
}

#[repr(C)]
pub struct BootInfo {
    pub memory_map: *const u8,
    pub memory_map_size: usize,
    pub descriptor_size: usize,
    pub descriptor_version: u32,
    pub framebuffer: Framebuffer,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Framebuffer {
    pub base: u64,
    pub size: usize,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    // UEFI PixelRedGreenBlueReserved8BitPerColor = 0, BGR = 1.
    pub format: u32,
}

/// The stable prefix used from a UEFI memory map descriptor (version 1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EfiMemoryDescriptor {
    pub memory_type: u32,
    pub physical_start: u64,
    pub number_of_pages: u64,
}

/// Parse the stable 40-byte prefix of one descriptor using the map's stride.
pub fn parse_efi_memory_descriptor(
    memory_map: &[u8],
    descriptor_size: usize,
    index: usize,
) -> Option<EfiMemoryDescriptor> {
    const MIN_DESCRIPTOR_SIZE: usize = 40;
    if descriptor_size < MIN_DESCRIPTOR_SIZE {
        return None;
    }
    let start = index.checked_mul(descriptor_size)?;
    let descriptor = memory_map.get(start..start.checked_add(descriptor_size)?)?;
    Some(EfiMemoryDescriptor {
        memory_type: u32::from_le_bytes(descriptor.get(..4)?.try_into().ok()?),
        physical_start: u64::from_le_bytes(descriptor.get(8..16)?.try_into().ok()?),
        number_of_pages: u64::from_le_bytes(descriptor.get(24..32)?.try_into().ok()?),
    })
}

/// Small testable page-state table. A zero entry is reserved, 1 is free, 2 is allocated.
pub struct FrameTable<const N: usize> {
    states: [u8; N],
    next_hint: usize,
    free_count: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameTableError {
    OutOfRange,
    NotAllocated,
    OverlappingAvailableRange,
}

impl<const N: usize> FrameTable<N> {
    pub const fn new() -> Self {
        Self {
            states: [0; N],
            next_hint: 0,
            free_count: 0,
        }
    }

    pub fn reset(&mut self) {
        self.states.fill(0);
        self.next_hint = 0;
        self.free_count = 0;
    }

    pub fn mark_available(&mut self, start: usize, count: usize) -> Result<(), FrameTableError> {
        let end = start
            .checked_add(count)
            .ok_or(FrameTableError::OutOfRange)?;
        if end > N {
            return Err(FrameTableError::OutOfRange);
        }
        if self.states[start..end].iter().any(|state| *state != 0) {
            return Err(FrameTableError::OverlappingAvailableRange);
        }
        self.states[start..end].fill(1);
        self.free_count += count;
        Ok(())
    }

    pub fn allocate(&mut self) -> Option<usize> {
        if N == 0 || self.free_count == 0 {
            return None;
        }
        for index in self.next_hint..N {
            if self.states[index] == 1 {
                self.states[index] = 2;
                self.next_hint = (index + 1) % N;
                self.free_count -= 1;
                return Some(index);
            }
        }
        for index in 0..self.next_hint {
            if self.states[index] == 1 {
                self.states[index] = 2;
                self.next_hint = (index + 1) % N;
                self.free_count -= 1;
                return Some(index);
            }
        }
        None
    }

    pub fn allocate_contiguous(&mut self, count: usize) -> Option<usize> {
        if count == 0 || count > N || self.free_count < count {
            return None;
        }
        let last_start = N - count;
        let first_end = self.next_hint.min(last_start + 1);
        for start in self.next_hint.min(last_start + 1)..=last_start {
            if self.states[start..start + count]
                .iter()
                .all(|state| *state == 1)
            {
                self.states[start..start + count].fill(2);
                self.next_hint = (start + count) % N;
                self.free_count -= count;
                return Some(start);
            }
        }
        for start in 0..first_end {
            if self.states[start..start + count]
                .iter()
                .all(|state| *state == 1)
            {
                self.states[start..start + count].fill(2);
                self.next_hint = (start + count) % N;
                self.free_count -= count;
                return Some(start);
            }
        }
        None
    }

    pub fn release(&mut self, index: usize) -> Result<(), FrameTableError> {
        let state = self
            .states
            .get_mut(index)
            .ok_or(FrameTableError::OutOfRange)?;
        if *state != 2 {
            return Err(FrameTableError::NotAllocated);
        }
        *state = 1;
        self.next_hint = self.next_hint.min(index);
        self.free_count += 1;
        Ok(())
    }

    pub fn free_count(&self) -> usize {
        self.free_count
    }
}

impl<const N: usize> Default for FrameTable<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl Framebuffer {
    pub const EMPTY: Self = Self {
        base: 0,
        size: 0,
        width: 0,
        height: 0,
        stride: 0,
        format: 0,
    };

    pub fn valid(&self) -> bool {
        self.base != 0
            && self.base.is_multiple_of(4)
            && self.width != 0
            && self.height != 0
            && self.width <= self.stride
            && self.format <= 1
            && self.base.checked_add(self.size as u64).is_some()
            && self.size <= isize::MAX as usize
            && (self.stride as usize)
                .checked_mul(self.height as usize)
                .and_then(|n| n.checked_mul(4))
                .is_some_and(|n| n <= self.size)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FrameTable, FrameTableError, parse_efi_memory_descriptor, pit_divisor_for_frequency,
    };

    #[test]
    fn parses_descriptor_fields_with_extended_stride() {
        let mut map = [0u8; 48];
        map[0..4].copy_from_slice(&7u32.to_le_bytes());
        map[8..16].copy_from_slice(&0x1234_5000u64.to_le_bytes());
        map[24..32].copy_from_slice(&16u64.to_le_bytes());
        let descriptor = parse_efi_memory_descriptor(&map, 48, 0).unwrap();
        assert_eq!(descriptor.memory_type, 7);
        assert_eq!(descriptor.physical_start, 0x1234_5000);
        assert_eq!(descriptor.number_of_pages, 16);
    }

    #[test]
    fn rejects_short_or_out_of_bounds_descriptors() {
        assert!(parse_efi_memory_descriptor(&[0; 39], 39, 0).is_none());
        assert!(parse_efi_memory_descriptor(&[0; 40], 40, 1).is_none());
        assert!(parse_efi_memory_descriptor(&[0; 80], usize::MAX, 2).is_none());
    }

    #[test]
    fn frame_table_allocates_and_releases_without_touching_reserved_frames() {
        let mut frames = FrameTable::<8>::new();
        frames.mark_available(2, 3).unwrap();
        assert_eq!(frames.free_count(), 3);
        assert_eq!(frames.allocate(), Some(2));
        assert_eq!(frames.allocate(), Some(3));
        assert_eq!(frames.release(3), Ok(()));
        assert_eq!(frames.release(3), Err(FrameTableError::NotAllocated));
        assert_eq!(frames.release(0), Err(FrameTableError::NotAllocated));
        assert_eq!(frames.free_count(), 2);
        assert_eq!(frames.allocate(), Some(3));
    }

    #[test]
    fn rejects_overlapping_and_out_of_range_frame_ranges() {
        let mut frames = FrameTable::<8>::new();
        frames.mark_available(1, 2).unwrap();
        assert_eq!(
            frames.mark_available(2, 2),
            Err(FrameTableError::OverlappingAvailableRange)
        );
        assert_eq!(
            frames.mark_available(7, 2),
            Err(FrameTableError::OutOfRange)
        );
        assert_eq!(
            frames.mark_available(usize::MAX, 2),
            Err(FrameTableError::OutOfRange)
        );
    }

    #[test]
    fn allocates_contiguous_frame_runs_and_returns_them_on_release() {
        let mut frames = FrameTable::<16>::new();
        frames.mark_available(2, 10).unwrap();
        assert_eq!(frames.allocate_contiguous(4), Some(2));
        assert_eq!(frames.free_count(), 6);
        assert_eq!(frames.allocate_contiguous(7), None);
        for frame in 2..6 {
            frames.release(frame).unwrap();
        }
        assert_eq!(frames.allocate_contiguous(7), Some(2));
        assert_eq!(frames.free_count(), 3);
    }

    #[test]
    fn zero_length_contiguous_allocations_are_rejected() {
        let mut frames = FrameTable::<4>::new();
        frames.mark_available(0, 4).unwrap();
        assert_eq!(frames.allocate_contiguous(0), None);
        assert_eq!(frames.free_count(), 4);
    }

    #[test]
    fn pit_divisor_rejects_unrepresentable_frequencies() {
        assert_eq!(pit_divisor_for_frequency(0), None);
        assert_eq!(pit_divisor_for_frequency(18), None);
        assert_eq!(pit_divisor_for_frequency(1_193_183), None);
    }

    #[test]
    fn pit_divisor_rounds_to_nearest_supported_count() {
        assert_eq!(pit_divisor_for_frequency(19), Some(62_799));
        assert_eq!(pit_divisor_for_frequency(100), Some(11_932));
        assert_eq!(pit_divisor_for_frequency(1_193_182), Some(1));
    }
}
