//! Minimal polled AHCI driver for one SATA disk using below-4-GiB DMA.
use core::{
    ptr,
    sync::atomic::{Ordering, fence},
};

use vibeos_kernel::{
    AtaIdentify, BlockDevice, BlockError, BlockGeometry, PciAddress, parse_ata_identify,
};

use crate::{pci, physical_memory};

const PAGE_SIZE: usize = 4096;
const DMA_PAGES: usize = 4;
const MAX_BLOCK_SIZE: usize = PAGE_SIZE;
const HBA_GHC: usize = 0x04;
const HBA_PI: usize = 0x0c;
const PORT_BASE: usize = 0x100;
const PORT_STRIDE: usize = 0x80;
const PORT_IS: usize = 0x10;
const PORT_CMD: usize = 0x18;
const PORT_TFD: usize = 0x20;
const PORT_SIG: usize = 0x24;
const PORT_SSTS: usize = 0x28;
const PORT_SERR: usize = 0x30;
const PORT_CI: usize = 0x38;
const CMD_ST: u32 = 1;
const CMD_FRE: u32 = 1 << 4;
const CMD_FR: u32 = 1 << 14;
const CMD_CR: u32 = 1 << 15;
const STATUS_TFES: u32 = 1 << 30;
const POLL_LIMIT: usize = 10_000_000;
const SATA_SIGNATURE: u32 = 0x0000_0101;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AhciError {
    InvalidBar,
    NoSataDisk,
    PortTimeout,
    DeviceError,
    UnsupportedIdentify,
    UnsupportedBlockSize,
    Memory,
}

pub struct AhciDisk {
    port: *mut u8,
    dma: *mut u8,
    dma_physical: u64,
    geometry: BlockGeometry,
}

impl AhciDisk {
    /// Locate the PCI AHCI controller and initialize its first attached SATA disk.
    ///
    /// # Safety
    /// Must run on the single boot CPU with interrupts disabled, after PCI
    /// enumeration, paging identity-maps MMIO and DMA below 4 GiB, and the
    /// physical allocator is initialized. The PCI mechanism #1 ports must be
    /// exclusively owned by the caller.
    pub unsafe fn initialize(address: PciAddress) -> Result<Self, AhciError> {
        // SAFETY: preconditions guarantee serialized PCI configuration access.
        let bar = unsafe { pci::read_config(address.bus, address.device, address.function, 0x24) };
        if bar == u32::MAX || bar & 1 != 0 || (bar >> 1) & 3 == 2 {
            return Err(AhciError::InvalidBar);
        }
        let hba_physical = (bar & !0x0f) as u64;
        if hba_physical == 0 || hba_physical + 0x1100 > (1u64 << 32) {
            return Err(AhciError::InvalidBar);
        }
        // SAFETY: writes only PCI Command bits; 16-bit access preserves W1C status.
        let command =
            unsafe { pci::read_config(address.bus, address.device, address.function, 0x04) } as u16;
        if !unsafe {
            pci::write_config_u16(
                address.bus,
                address.device,
                address.function,
                0x04,
                command | 0x0006,
            )
        } {
            return Err(AhciError::InvalidBar);
        }
        let hba = hba_physical as *mut u8;
        // SAFETY: BAR5 is a validated MMIO region and is identity-mapped below 4 GiB.
        unsafe { mmio_write(hba, HBA_GHC, mmio_read(hba, HBA_GHC) | (1 << 31)) };
        let ports = unsafe { mmio_read(hba, HBA_PI) };
        let mut selected = None;
        let count = ((unsafe { mmio_read(hba, 0x00) } & 0x1f) + 1).min(32);
        for index in 0..count {
            if ports & (1 << index) == 0 {
                continue;
            }
            let port = unsafe { hba.add(PORT_BASE + index as usize * PORT_STRIDE) };
            let ssts = unsafe { mmio_read(port, PORT_SSTS) };
            let signature = unsafe { mmio_read(port, PORT_SIG) };
            if ssts & 0x0f == 3 && (ssts >> 8) & 0x0f == 1 && signature == SATA_SIGNATURE {
                selected = Some(port);
                break;
            }
        }
        let port = selected.ok_or(AhciError::NoSataDisk)?;

        // SAFETY: all four contiguous pages are reserved solely for AHCI DMA.
        let dma_physical = unsafe { physical_memory::allocate_contiguous_frames(DMA_PAGES) }
            .map_err(|_| AhciError::Memory)?;
        let dma = dma_physical as *mut u8;
        // SAFETY: physical allocation is identity-mapped and exclusively owned.
        unsafe { ptr::write_bytes(dma, 0, DMA_PAGES * PAGE_SIZE) };

        unsafe { stop_engine(port)? };
        unsafe {
            mmio_write(port, 0x00, dma_physical as u32);
            mmio_write(port, 0x04, (dma_physical >> 32) as u32);
            mmio_write(port, 0x08, (dma_physical + PAGE_SIZE as u64) as u32);
            mmio_write(port, 0x0c, 0);
            mmio_write(port, PORT_SERR, u32::MAX);
            mmio_write(port, PORT_IS, u32::MAX);
            let command = mmio_read(port, PORT_CMD) | CMD_FRE;
            mmio_write(port, PORT_CMD, command);
            mmio_write(port, PORT_CMD, command | CMD_ST);
        }

        let mut disk = Self {
            port,
            dma,
            dma_physical,
            geometry: BlockGeometry::new(1, 512).unwrap(),
        };
        disk.command(0xec, 0, false, 512)
            .map_err(|_| AhciError::DeviceError)?;
        // SAFETY: IDENTIFY DMA wrote exactly 512 bytes to the allocated buffer.
        let identify: &[u8; 512] = unsafe { &*(dma.add(3 * PAGE_SIZE) as *const [u8; 512]) };
        let AtaIdentify {
            block_count,
            block_size,
        } = parse_ata_identify(identify).ok_or(AhciError::UnsupportedIdentify)?;
        if block_size as usize > MAX_BLOCK_SIZE {
            return Err(AhciError::UnsupportedBlockSize);
        }
        disk.geometry = BlockGeometry::new(block_count, block_size)
            .map_err(|_| AhciError::UnsupportedIdentify)?;
        Ok(disk)
    }

    fn command(
        &mut self,
        opcode: u8,
        lba: u64,
        write: bool,
        byte_count: usize,
    ) -> Result<(), BlockError> {
        if byte_count == 0 || byte_count > MAX_BLOCK_SIZE || lba >= (1u64 << 48) {
            return Err(BlockError::OutOfRange);
        }
        for _ in 0..POLL_LIMIT {
            if unsafe { mmio_read(self.port, PORT_TFD) } & 0x88 == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        if unsafe { mmio_read(self.port, PORT_TFD) } & 0x88 != 0 {
            return Err(BlockError::DeviceFailure);
        }

        let table = unsafe { self.dma.add(2 * PAGE_SIZE) };
        let data = unsafe { self.dma.add(3 * PAGE_SIZE) };
        let fis = [
            0x27,
            0x80,
            opcode,
            0, // Features
            lba as u8,
            (lba >> 8) as u8,
            (lba >> 16) as u8,
            0x40,
            (lba >> 24) as u8,
            (lba >> 32) as u8,
            (lba >> 40) as u8,
            0, // Features (expanded)
            1, // Sector count (low)
            0, // Sector count (high)
            0, // ICC
            0, // Control
        ];
        // SAFETY: command table and command header reside in owned DMA pages.
        unsafe {
            ptr::write_bytes(table, 0, PAGE_SIZE);
            ptr::copy_nonoverlapping(fis.as_ptr(), table, fis.len());
            let prdt = table.add(128);
            (prdt as *mut u32).write_unaligned(data as u32);
            (prdt.add(4) as *mut u32).write_unaligned(0);
            (prdt.add(8) as *mut u32).write_unaligned(0);
            (prdt.add(12) as *mut u32).write_unaligned((byte_count as u32 - 1) & 0x003f_ffff);
            let header = self.dma;
            (header as *mut u16).write_unaligned(5 | if write { 1 << 6 } else { 0 });
            (header.add(2) as *mut u16).write_unaligned(1);
            (header.add(4) as *mut u32).write_unaligned(0);
            (header.add(8) as *mut u32)
                .write_unaligned((self.dma_physical + 2 * PAGE_SIZE as u64) as u32);
            (header.add(12) as *mut u32).write_unaligned(0);
            mmio_write(self.port, PORT_IS, u32::MAX);
            fence(Ordering::SeqCst);
            mmio_write(self.port, PORT_CI, 1);
        }
        let mut completed = false;
        for _ in 0..POLL_LIMIT {
            if unsafe { mmio_read(self.port, PORT_CI) } & 1 == 0 {
                completed = true;
                break;
            }
            core::hint::spin_loop();
        }
        fence(Ordering::SeqCst);
        let status = unsafe { mmio_read(self.port, PORT_IS) };
        if !completed || status & STATUS_TFES != 0 {
            return Err(BlockError::DeviceFailure);
        }
        Ok(())
    }
}

impl BlockDevice for AhciDisk {
    fn geometry(&self) -> BlockGeometry {
        self.geometry
    }

    fn read_blocks(&mut self, start_block: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.geometry.validate_transfer(start_block, buffer.len())?;
        let block_size = self.geometry.block_size() as usize;
        let dma = unsafe { self.dma.add(3 * PAGE_SIZE) };
        for (index, output) in buffer.chunks_exact_mut(block_size).enumerate() {
            self.command(0x25, start_block + index as u64, false, block_size)?;
            // SAFETY: completed DMA populated this block and output is exactly block-sized.
            unsafe { ptr::copy_nonoverlapping(dma, output.as_mut_ptr(), block_size) };
        }
        Ok(())
    }

    fn write_blocks(&mut self, start_block: u64, buffer: &[u8]) -> Result<(), BlockError> {
        self.geometry.validate_transfer(start_block, buffer.len())?;
        let block_size = self.geometry.block_size() as usize;
        let dma = unsafe { self.dma.add(3 * PAGE_SIZE) };
        for (index, input) in buffer.chunks_exact(block_size).enumerate() {
            // SAFETY: DMA bounce buffer is exclusive and large enough for one block.
            unsafe { ptr::copy_nonoverlapping(input.as_ptr(), dma, block_size) };
            self.command(0x35, start_block + index as u64, true, block_size)?;
        }
        Ok(())
    }
}

unsafe fn stop_engine(port: *mut u8) -> Result<(), AhciError> {
    // SAFETY: caller passes a valid implemented AHCI port register base.
    unsafe {
        let command = mmio_read(port, PORT_CMD) & !CMD_ST;
        mmio_write(port, PORT_CMD, command);
        if !wait_clear(port, PORT_CMD, CMD_CR) {
            return Err(AhciError::PortTimeout);
        }
        let command = mmio_read(port, PORT_CMD) & !CMD_FRE;
        mmio_write(port, PORT_CMD, command);
        if !wait_clear(port, PORT_CMD, CMD_FR) {
            return Err(AhciError::PortTimeout);
        }
    }
    Ok(())
}

unsafe fn wait_clear(base: *mut u8, offset: usize, mask: u32) -> bool {
    for _ in 0..POLL_LIMIT {
        if unsafe { mmio_read(base, offset) } & mask == 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

unsafe fn mmio_read(base: *mut u8, offset: usize) -> u32 {
    // SAFETY: caller guarantees offset is a valid aligned register in the mapped BAR.
    unsafe { ptr::read_volatile(base.add(offset) as *const u32) }
}

unsafe fn mmio_write(base: *mut u8, offset: usize, value: u32) {
    // SAFETY: caller guarantees offset is a valid aligned register in the mapped BAR.
    unsafe { ptr::write_volatile(base.add(offset) as *mut u32, value) }
}
