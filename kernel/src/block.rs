//! Block-oriented storage interface and a small borrowed-device registry.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlockError {
    InvalidGeometry,
    OutOfRange,
    MisalignedBuffer,
    ReadOnly,
    DeviceFailure,
    DeviceNotFound,
    RegistryFull,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlockGeometry {
    block_count: u64,
    block_size: u32,
}

impl BlockGeometry {
    pub const fn new(block_count: u64, block_size: u32) -> Result<Self, BlockError> {
        if block_count == 0 || block_size == 0 {
            return Err(BlockError::InvalidGeometry);
        }
        Ok(Self {
            block_count,
            block_size,
        })
    }

    pub const fn block_count(self) -> u64 {
        self.block_count
    }

    pub const fn block_size(self) -> u32 {
        self.block_size
    }

    /// Validate a byte buffer against a contiguous range of device blocks.
    pub fn validate_transfer(self, start_block: u64, byte_length: usize) -> Result<(), BlockError> {
        let block_size = self.block_size as usize;
        if !byte_length.is_multiple_of(block_size) {
            return Err(BlockError::MisalignedBuffer);
        }
        let transfer_count =
            u64::try_from(byte_length / block_size).map_err(|_| BlockError::OutOfRange)?;
        let end = start_block
            .checked_add(transfer_count)
            .ok_or(BlockError::OutOfRange)?;
        if end > self.block_count {
            return Err(BlockError::OutOfRange);
        }
        Ok(())
    }
}

/// A device reads and writes complete logical blocks in ascending LBA order.
pub trait BlockDevice {
    fn geometry(&self) -> BlockGeometry;

    /// Fill `buffer` from `start_block`; its length must be block-aligned.
    fn read_blocks(&mut self, start_block: u64, buffer: &mut [u8]) -> Result<(), BlockError>;

    /// Write `buffer` beginning at `start_block`; its length must be block-aligned.
    fn write_blocks(&mut self, start_block: u64, buffer: &[u8]) -> Result<(), BlockError>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlockDeviceId(usize);

/// Non-owning registry. Device registration is append-only and each access is
/// exclusive through the mutable registry borrow, so no global lock is needed.
pub struct BlockDeviceRegistry<'a, const N: usize> {
    devices: [Option<&'a mut (dyn BlockDevice + 'a)>; N],
    len: usize,
}

impl<'a, const N: usize> BlockDeviceRegistry<'a, N> {
    pub const fn new() -> Self {
        Self {
            devices: [const { None }; N],
            len: 0,
        }
    }

    pub fn register(
        &mut self,
        device: &'a mut (dyn BlockDevice + 'a),
    ) -> Result<BlockDeviceId, BlockError> {
        if self.len == N {
            return Err(BlockError::RegistryFull);
        }
        let id = BlockDeviceId(self.len);
        self.devices[self.len] = Some(device);
        self.len += 1;
        Ok(id)
    }

    pub fn get_mut(
        &mut self,
        id: BlockDeviceId,
    ) -> Result<&mut (dyn BlockDevice + 'a), BlockError> {
        self.devices
            .get_mut(id.0)
            .and_then(Option::as_deref_mut)
            .ok_or(BlockError::DeviceNotFound)
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl<const N: usize> Default for BlockDeviceRegistry<'_, N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{BlockDevice, BlockDeviceId, BlockDeviceRegistry, BlockError, BlockGeometry};

    struct TestDevice {
        bytes: [u8; 1024],
        read_only: bool,
    }

    impl BlockDevice for TestDevice {
        fn geometry(&self) -> BlockGeometry {
            BlockGeometry::new(2, 512).unwrap()
        }

        fn read_blocks(&mut self, start_block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
            self.geometry()
                .validate_transfer(start_block, buffer.len())?;
            let start = start_block as usize * 512;
            buffer.copy_from_slice(&self.bytes[start..start + buffer.len()]);
            Ok(())
        }

        fn write_blocks(&mut self, start_block: u64, buffer: &[u8]) -> Result<(), BlockError> {
            if self.read_only {
                return Err(BlockError::ReadOnly);
            }
            self.geometry()
                .validate_transfer(start_block, buffer.len())?;
            let start = start_block as usize * 512;
            self.bytes[start..start + buffer.len()].copy_from_slice(buffer);
            Ok(())
        }
    }

    #[test]
    fn geometry_checks_block_aligned_ranges_without_overflow() {
        let geometry = BlockGeometry::new(4, 4096).unwrap();
        assert_eq!(geometry.block_size(), 4096);
        assert_eq!(geometry.block_count(), 4);
        assert_eq!(geometry.validate_transfer(1, 8192), Ok(()));
        assert_eq!(
            geometry.validate_transfer(0, 4095),
            Err(BlockError::MisalignedBuffer)
        );
        assert_eq!(
            geometry.validate_transfer(u64::MAX, 4096),
            Err(BlockError::OutOfRange)
        );
        assert_eq!(geometry.validate_transfer(4, 0), Ok(()));
        assert_eq!(BlockGeometry::new(0, 512), Err(BlockError::InvalidGeometry));
    }

    #[test]
    fn registry_routes_reads_and_writes_to_registered_device() {
        let mut device = TestDevice {
            bytes: [0; 1024],
            read_only: false,
        };
        let mut registry = BlockDeviceRegistry::<1>::new();
        let id = registry.register(&mut device).unwrap();
        assert_eq!(registry.len(), 1);
        assert!(!registry.is_empty());

        let mut written = [0x5a; 512];
        registry
            .get_mut(id)
            .unwrap()
            .write_blocks(1, &written)
            .unwrap();
        written.fill(0);
        registry
            .get_mut(id)
            .unwrap()
            .read_blocks(1, &mut written)
            .unwrap();
        assert!(written.iter().all(|byte| *byte == 0x5a));
    }

    #[test]
    fn registry_reports_capacity_missing_ids_and_read_only_devices() {
        let mut device = TestDevice {
            bytes: [0; 1024],
            read_only: true,
        };
        let mut second_device = TestDevice {
            bytes: [0; 1024],
            read_only: false,
        };
        let mut registry = BlockDeviceRegistry::<1>::new();
        let id = registry.register(&mut device).unwrap();
        assert_eq!(
            registry.register(&mut second_device),
            Err(BlockError::RegistryFull)
        );
        assert_eq!(
            registry.get_mut(BlockDeviceId(1)).err(),
            Some(BlockError::DeviceNotFound)
        );
        assert_eq!(
            registry.get_mut(id).unwrap().write_blocks(0, &[1; 512]),
            Err(BlockError::ReadOnly)
        );
    }
}
