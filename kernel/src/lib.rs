#![no_std]

//! Shared boot handoff ABI. Addresses remain valid while loader memory is reserved.
mod block;
pub mod desktop;
mod font8x8;
mod graphics;
mod heap;
pub mod input;
pub mod page_table;
pub mod process;
pub mod syscall;
pub mod task;
pub mod user_elf;

pub use block::{BlockDevice, BlockDeviceId, BlockDeviceRegistry, BlockError, BlockGeometry};
pub use graphics::{Canvas, PixelFormat};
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeyEvent {
    pub code: u8,
    pub pressed: bool,
    pub extended: bool,
    pub ascii: Option<u8>,
}

/// Decoder for the common set-1 byte stream emitted by a translated PS/2 port.
#[derive(Default)]
pub struct Set1Decoder {
    extended: bool,
    pause_bytes_remaining: u8,
    left_shift: bool,
    right_shift: bool,
    caps_lock: bool,
}

impl Set1Decoder {
    pub fn feed(&mut self, byte: u8) -> Option<KeyEvent> {
        if self.pause_bytes_remaining != 0 {
            self.pause_bytes_remaining -= 1;
            return None;
        }
        if byte == 0xe1 {
            self.extended = false;
            self.pause_bytes_remaining = 5;
            return None;
        }
        if byte == 0xe0 {
            self.extended = true;
            return None;
        }
        let extended = core::mem::replace(&mut self.extended, false);
        let pressed = byte & 0x80 == 0;
        let code = byte & 0x7f;
        if !extended {
            match code {
                0x2a => self.left_shift = pressed,
                0x36 => self.right_shift = pressed,
                0x3a if pressed => self.caps_lock = !self.caps_lock,
                _ => {}
            }
        }
        let shifted = self.left_shift || self.right_shift;
        Some(KeyEvent {
            code,
            pressed,
            extended,
            ascii: if pressed && !extended {
                set1_ascii(code, shifted, self.caps_lock)
            } else {
                None
            },
        })
    }
}

fn set1_ascii(code: u8, shifted: bool, caps_lock: bool) -> Option<u8> {
    const LETTERS: &[(u8, u8)] = &[
        (0x1e, b'a'),
        (0x30, b'b'),
        (0x2e, b'c'),
        (0x20, b'd'),
        (0x12, b'e'),
        (0x21, b'f'),
        (0x22, b'g'),
        (0x23, b'h'),
        (0x17, b'i'),
        (0x24, b'j'),
        (0x25, b'k'),
        (0x26, b'l'),
        (0x32, b'm'),
        (0x31, b'n'),
        (0x18, b'o'),
        (0x19, b'p'),
        (0x10, b'q'),
        (0x13, b'r'),
        (0x1f, b's'),
        (0x14, b't'),
        (0x16, b'u'),
        (0x2f, b'v'),
        (0x11, b'w'),
        (0x2d, b'x'),
        (0x15, b'y'),
        (0x2c, b'z'),
    ];
    if let Some((_, letter)) = LETTERS.iter().find(|(scan, _)| *scan == code) {
        return Some(if shifted ^ caps_lock {
            letter.to_ascii_uppercase()
        } else {
            *letter
        });
    }
    let plain = match code {
        0x02..=0x0a => b"123456789"[(code - 0x02) as usize],
        0x0b => b'0',
        0x0c => b'-',
        0x0d => b'=',
        0x0e => 0x08,
        0x0f => b'\t',
        0x1a => b'[',
        0x1b => b']',
        0x1c => b'\n',
        0x27 => b';',
        0x28 => b'\'',
        0x29 => b'`',
        0x2b => b'\\',
        0x33 => b',',
        0x34 => b'.',
        0x35 => b'/',
        0x39 => b' ',
        _ => return None,
    };
    if !shifted {
        return Some(plain);
    }
    Some(match plain {
        b'1' => b'!',
        b'2' => b'@',
        b'3' => b'#',
        b'4' => b'$',
        b'5' => b'%',
        b'6' => b'^',
        b'7' => b'&',
        b'8' => b'*',
        b'9' => b'(',
        b'0' => b')',
        b'-' => b'_',
        b'=' => b'+',
        b'[' => b'{',
        b']' => b'}',
        b';' => b':',
        b'\'' => b'"',
        b'`' => b'~',
        b'\\' => b'|',
        b',' => b'<',
        b'.' => b'>',
        b'/' => b'?',
        other => other,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MousePacket {
    pub buttons: u8,
    pub delta_x: i16,
    pub delta_y: i16,
    pub overflow: bool,
}

pub struct Ps2MouseDecoder {
    bytes: [u8; 3],
    index: u8,
}

impl Ps2MouseDecoder {
    pub const fn new() -> Self {
        Self {
            bytes: [0; 3],
            index: 0,
        }
    }

    pub fn feed(&mut self, byte: u8) -> Option<MousePacket> {
        if self.index == 0 {
            if byte & 0x08 == 0 {
                return None;
            }
            self.bytes[0] = byte;
            self.index = 1;
            return None;
        }
        self.bytes[self.index as usize] = byte;
        self.index += 1;
        if self.index != 3 {
            return None;
        }
        self.index = 0;

        let header = self.bytes[0];
        let overflow = header & 0xc0 != 0;
        let delta_x = signed_mouse_delta(self.bytes[1], header & 0x10 != 0);
        let delta_y = signed_mouse_delta(self.bytes[2], header & 0x20 != 0);
        Some(MousePacket {
            buttons: header & 0x07,
            delta_x: if overflow { 0 } else { delta_x },
            delta_y: if overflow { 0 } else { delta_y },
            overflow,
        })
    }
}

impl Default for Ps2MouseDecoder {
    fn default() -> Self {
        Self::new()
    }
}

fn signed_mouse_delta(byte: u8, negative: bool) -> i16 {
    if negative {
        byte as i16 - 256
    } else {
        byte as i16
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PciAddress {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PciFunction {
    pub address: PciAddress,
    pub vendor_id: u16,
    pub device_id: u16,
    pub revision: u8,
    pub programming_interface: u8,
    pub subclass: u8,
    pub class_code: u8,
    pub header_type: u8,
    pub secondary_bus: Option<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AtaIdentify {
    pub block_count: u64,
    pub block_size: u32,
}

/// Read LBA48 capacity and the optional logical sector size from ATA IDENTIFY.
pub fn parse_ata_identify(data: &[u8; 512]) -> Option<AtaIdentify> {
    let word = |index: usize| u16::from_le_bytes([data[index * 2], data[index * 2 + 1]]);
    let command_sets = word(83);
    if command_sets & 0xc000 != 0x4000 || command_sets & (1 << 10) == 0 {
        return None;
    }
    let block_count = (word(100) as u64)
        | ((word(101) as u64) << 16)
        | ((word(102) as u64) << 32)
        | ((word(103) as u64) << 48);
    if block_count == 0 {
        return None;
    }
    let sector_info = word(106);
    let block_size = if sector_info & 0xc000 == 0x4000 && sector_info & (1 << 12) != 0 {
        let words = (word(117) as u32) | ((word(118) as u32) << 16);
        let bytes = words.checked_mul(2)?;
        if bytes < 512 || !bytes.is_multiple_of(512) {
            return None;
        }
        bytes
    } else {
        512
    };
    Some(AtaIdentify {
        block_count,
        block_size,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MbrPartition {
    partition_type: u8,
    start_lba: u32,
    sector_count: u32,
}

impl MbrPartition {
    pub const fn partition_type(self) -> u8 {
        self.partition_type
    }
    pub const fn start_lba(self) -> u32 {
        self.start_lba
    }
    pub const fn sector_count(self) -> u32 {
        self.sector_count
    }
}

/// Read the first non-empty primary MBR partition and verify its disk bounds.
pub fn parse_mbr_partition(sector: &[u8; 512], device_blocks: u64) -> Option<MbrPartition> {
    if sector[510] != 0x55 || sector[511] != 0xaa {
        return None;
    }
    for index in 0..4 {
        let offset = 446 + index * 16;
        let partition_type = sector[offset + 4];
        if partition_type == 0 {
            continue;
        }
        let start_lba = u32::from_le_bytes(sector[offset + 8..offset + 12].try_into().ok()?);
        let sector_count = u32::from_le_bytes(sector[offset + 12..offset + 16].try_into().ok()?);
        let end = (start_lba as u64).checked_add(sector_count as u64)?;
        if start_lba == 0 || sector_count == 0 || end > device_blocks {
            return None;
        }
        return Some(MbrPartition {
            partition_type,
            start_lba,
            sector_count,
        });
    }
    None
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fat16Volume {
    partition_start: u32,
    total_sectors: u32,
    bytes_per_sector: u16,
    sectors_per_cluster: u8,
    reserved_sectors: u16,
    fat_count: u8,
    root_entry_count: u16,
    sectors_per_fat: u16,
    root_directory_sectors: u32,
    cluster_count: u32,
}

impl Fat16Volume {
    pub const fn total_sectors(self) -> u32 {
        self.total_sectors
    }
    pub const fn bytes_per_sector(self) -> u16 {
        self.bytes_per_sector
    }
    pub const fn sectors_per_cluster(self) -> u8 {
        self.sectors_per_cluster
    }
    pub const fn root_entry_count(self) -> u16 {
        self.root_entry_count
    }
    pub const fn cluster_count(self) -> u32 {
        self.cluster_count
    }
    pub const fn root_directory_sectors(self) -> u32 {
        self.root_directory_sectors
    }
    pub const fn root_directory_lba(self) -> u64 {
        self.partition_start as u64
            + self.reserved_sectors as u64
            + self.fat_count as u64 * self.sectors_per_fat as u64
    }
}

/// Validate a FAT16 volume boot record and derive its fixed root-directory layout.
pub fn parse_fat16_bpb(
    sector: &[u8; 512],
    partition: MbrPartition,
    device_block_size: u32,
) -> Option<Fat16Volume> {
    if !matches!(partition.partition_type, 0x04 | 0x06 | 0x0e)
        || sector[510] != 0x55
        || sector[511] != 0xaa
    {
        return None;
    }
    let u16_at = |offset: usize| u16::from_le_bytes([sector[offset], sector[offset + 1]]);
    let u32_at = |offset: usize| u32::from_le_bytes(sector[offset..offset + 4].try_into().unwrap());
    let bytes_per_sector = u16_at(11);
    let sectors_per_cluster = sector[13];
    let reserved_sectors = u16_at(14);
    let fat_count = sector[16];
    let root_entry_count = u16_at(17);
    let total16 = u16_at(19) as u32;
    let sectors_per_fat = u16_at(22);
    let total_sectors = if total16 != 0 { total16 } else { u32_at(32) };
    if bytes_per_sector as u32 != device_block_size
        || !bytes_per_sector.is_power_of_two()
        || sectors_per_cluster == 0
        || !sectors_per_cluster.is_power_of_two()
        || sectors_per_cluster > 128
        || reserved_sectors == 0
        || !(1..=2).contains(&fat_count)
        || root_entry_count == 0
        || sectors_per_fat == 0
        || total_sectors == 0
        || total_sectors > partition.sector_count
    {
        return None;
    }
    let root_bytes = (root_entry_count as u32).checked_mul(32)?;
    let root_directory_sectors = root_bytes.div_ceil(bytes_per_sector as u32);
    let data_start = (reserved_sectors as u32)
        .checked_add((fat_count as u32).checked_mul(sectors_per_fat as u32)?)?
        .checked_add(root_directory_sectors)?;
    if data_start >= total_sectors {
        return None;
    }
    let cluster_count = (total_sectors - data_start) / sectors_per_cluster as u32;
    if !(4085..=65524).contains(&cluster_count) {
        return None;
    }
    let fat_entries = (sectors_per_fat as u32).checked_mul(bytes_per_sector as u32)? / 2;
    if fat_entries < cluster_count + 2 {
        return None;
    }
    Some(Fat16Volume {
        partition_start: partition.start_lba,
        total_sectors,
        bytes_per_sector,
        sectors_per_cluster,
        reserved_sectors,
        fat_count,
        root_entry_count,
        sectors_per_fat,
        root_directory_sectors,
        cluster_count,
    })
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FatDirectoryEntry {
    pub short_name: [u8; 11],
    pub attributes: u8,
    pub first_cluster: u16,
    pub file_size: u32,
}

/// Parse one live short-name FAT directory entry; omit deleted, long-name, and volume labels.
pub fn parse_fat_directory_entry(data: &[u8; 32]) -> Option<FatDirectoryEntry> {
    if data[0] == 0 || data[0] == 0xe5 || data[11] == 0x0f || data[11] & 0x08 != 0 {
        return None;
    }
    Some(FatDirectoryEntry {
        short_name: data[..11].try_into().ok()?,
        attributes: data[11],
        first_cluster: u16::from_le_bytes([data[26], data[27]]),
        file_size: u32::from_le_bytes(data[28..32].try_into().ok()?),
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fat16Error {
    Device(BlockError),
    UnsupportedBlockSize,
    InvalidMbr,
    InvalidVolume,
    InvalidPath,
    NotFound,
    NotDirectory,
    IsDirectory,
    CrossDirectoryRenameUnsupported,
    AlreadyExists,
    DirectoryNotEmpty,
    DirectoryFull,
    NoSpace,
    FileTooLarge,
    InvalidClusterChain,
    BufferTooSmall,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum FatDirectory {
    Root,
    Cluster(u16),
}

#[derive(Clone, Copy)]
struct DirectorySlot {
    lba: u64,
    offset: usize,
}

/// FAT16 view over a block device, with bounded cluster-chain reads and writes.
pub struct Fat16<'a> {
    device: &'a mut dyn BlockDevice,
    volume: Fat16Volume,
}

impl<'a> Fat16<'a> {
    pub fn mount(device: &'a mut dyn BlockDevice) -> Result<Self, Fat16Error> {
        let geometry = device.geometry();
        if geometry.block_size() != 512 {
            return Err(Fat16Error::UnsupportedBlockSize);
        }
        let mut sector = [0u8; 512];
        device
            .read_blocks(0, &mut sector)
            .map_err(Fat16Error::Device)?;
        let partition =
            parse_mbr_partition(&sector, geometry.block_count()).ok_or(Fat16Error::InvalidMbr)?;
        let volume_lba = partition.start_lba as u64;
        device
            .read_blocks(volume_lba, &mut sector)
            .map_err(Fat16Error::Device)?;
        let volume = parse_fat16_bpb(&sector, partition, geometry.block_size())
            .ok_or(Fat16Error::InvalidVolume)?;
        Ok(Self { device, volume })
    }

    pub const fn volume(&self) -> Fat16Volume {
        self.volume
    }

    /// Copy the short-name entries in a root or nested directory into a bounded caller buffer.
    ///
    /// The path names the directory itself; an empty path lists the FAT16 root. Deleted,
    /// volume-label, long-name, and `.`/`..` entries are omitted. Returns `BufferTooSmall`
    /// instead of silently truncating when the destination cannot hold the full listing.
    pub fn list_directory(
        &mut self,
        path: &[[u8; 11]],
        output: &mut [FatDirectoryEntry],
    ) -> Result<usize, Fat16Error> {
        if path.iter().any(|name| !valid_short_name(name)) {
            return Err(Fat16Error::InvalidPath);
        }
        let mut directory = FatDirectory::Root;
        for name in path {
            let entry = self
                .find_entry(&directory, name)?
                .ok_or(Fat16Error::NotFound)?;
            if entry.attributes & 0x10 == 0 {
                return Err(Fat16Error::NotDirectory);
            }
            directory = FatDirectory::Cluster(entry.first_cluster);
        }

        let mut count = 0;
        let mut sector = [0u8; 512];
        match directory {
            FatDirectory::Root => {
                for index in 0..self.volume.root_directory_sectors {
                    let lba = self.volume.root_directory_lba() + index as u64;
                    self.device
                        .read_blocks(lba, &mut sector)
                        .map_err(Fat16Error::Device)?;
                    if append_directory_entries(&sector, output, &mut count)? {
                        return Ok(count);
                    }
                }
                Ok(count)
            }
            FatDirectory::Cluster(mut current) => {
                let mut slow = Some(current);
                let mut fast = Some(current);
                for _ in 0..self.volume.cluster_count {
                    let base = self.cluster_lba(current)?;
                    for sector_index in 0..self.volume.sectors_per_cluster {
                        self.device
                            .read_blocks(base + sector_index as u64, &mut sector)
                            .map_err(Fat16Error::Device)?;
                        if append_directory_entries(&sector, output, &mut count)? {
                            return Ok(count);
                        }
                    }
                    let Some(next) = self.next_cluster(current)? else {
                        return Ok(count);
                    };
                    current = next;
                    slow = match slow {
                        Some(cluster) => self.next_cluster(cluster)?,
                        None => None,
                    };
                    fast = match fast {
                        Some(cluster) => self.next_cluster(cluster)?,
                        None => None,
                    };
                    fast = match fast {
                        Some(cluster) => self.next_cluster(cluster)?,
                        None => None,
                    };
                    if slow.is_some() && slow == fast {
                        return Err(Fat16Error::InvalidClusterChain);
                    }
                }
                Err(Fat16Error::InvalidClusterChain)
            }
        }
    }

    /// Read a file addressed by an array of uppercase 8.3 names, e.g.
    /// `&[*b"EFI        ", *b"BOOT       ", *b"BOOTX64 EFI"]`.
    pub fn read_file(&mut self, path: &[[u8; 11]], output: &mut [u8]) -> Result<usize, Fat16Error> {
        if path.is_empty() || path.iter().any(|name| !valid_short_name(name)) {
            return Err(Fat16Error::InvalidPath);
        }
        let mut directory = FatDirectory::Root;
        for name in &path[..path.len() - 1] {
            let entry = self
                .find_entry(&directory, name)?
                .ok_or(Fat16Error::NotFound)?;
            if entry.attributes & 0x10 == 0 {
                return Err(Fat16Error::NotDirectory);
            }
            directory = FatDirectory::Cluster(entry.first_cluster);
        }
        let entry = self
            .find_entry(&directory, &path[path.len() - 1])?
            .ok_or(Fat16Error::NotFound)?;
        if entry.attributes & 0x10 != 0 {
            return Err(Fat16Error::IsDirectory);
        }
        let length = usize::try_from(entry.file_size).map_err(|_| Fat16Error::BufferTooSmall)?;
        if output.len() < length {
            return Err(Fat16Error::BufferTooSmall);
        }
        if length == 0 {
            return Ok(0);
        }
        let mut current = entry.first_cluster;
        let mut remaining = length;
        let mut output_offset = 0;
        let bytes_per_cluster = self.volume.sectors_per_cluster as usize * 512;
        let needed_clusters = length.div_ceil(bytes_per_cluster) as u32;
        self.validate_chain(current, needed_clusters)?;
        for cluster_index in 0..needed_clusters {
            for sector_index in 0..self.volume.sectors_per_cluster {
                let lba = self.cluster_lba(current)? + sector_index as u64;
                let mut sector = [0u8; 512];
                self.device
                    .read_blocks(lba, &mut sector)
                    .map_err(Fat16Error::Device)?;
                let count = remaining.min(sector.len());
                output[output_offset..output_offset + count].copy_from_slice(&sector[..count]);
                output_offset += count;
                remaining -= count;
                if remaining == 0 {
                    return Ok(length);
                }
            }
            if cluster_index + 1 < needed_clusters {
                current = self
                    .next_cluster(current)?
                    .ok_or(Fat16Error::InvalidClusterChain)?;
            }
        }
        Err(Fat16Error::InvalidClusterChain)
    }

    fn find_entry(
        &mut self,
        directory: &FatDirectory,
        short_name: &[u8; 11],
    ) -> Result<Option<FatDirectoryEntry>, Fat16Error> {
        let mut sector = [0u8; 512];
        match *directory {
            FatDirectory::Root => {
                for index in 0..self.volume.root_directory_sectors {
                    let lba = self.volume.root_directory_lba() + index as u64;
                    self.device
                        .read_blocks(lba, &mut sector)
                        .map_err(Fat16Error::Device)?;
                    if let Some(entry) = find_short_name(&sector, short_name) {
                        return Ok(entry);
                    }
                    if sector.as_chunks::<32>().0.iter().any(|entry| entry[0] == 0) {
                        return Ok(None);
                    }
                }
                Ok(None)
            }
            FatDirectory::Cluster(mut current) => {
                let mut slow = Some(current);
                let mut fast = Some(current);
                for _ in 0..self.volume.cluster_count {
                    let cluster_lba = self.cluster_lba(current)?;
                    for sector_index in 0..self.volume.sectors_per_cluster {
                        self.device
                            .read_blocks(cluster_lba + sector_index as u64, &mut sector)
                            .map_err(Fat16Error::Device)?;
                        if let Some(entry) = find_short_name(&sector, short_name) {
                            return Ok(entry);
                        }
                        if sector.as_chunks::<32>().0.iter().any(|entry| entry[0] == 0) {
                            return Ok(None);
                        }
                    }
                    let Some(next) = self.next_cluster(current)? else {
                        return Ok(None);
                    };
                    current = next;
                    slow = match slow {
                        Some(cluster) => self.next_cluster(cluster)?,
                        None => None,
                    };
                    fast = match fast {
                        Some(cluster) => self.next_cluster(cluster)?,
                        None => None,
                    };
                    fast = match fast {
                        Some(cluster) => self.next_cluster(cluster)?,
                        None => None,
                    };
                    if slow.is_some() && slow == fast {
                        return Err(Fat16Error::InvalidClusterChain);
                    }
                }
                Err(Fat16Error::InvalidClusterChain)
            }
        }
    }

    fn find_entry_slot(
        &mut self,
        directory: &FatDirectory,
        short_name: &[u8; 11],
    ) -> Result<Option<(DirectorySlot, FatDirectoryEntry)>, Fat16Error> {
        let mut sector = [0u8; 512];
        match *directory {
            FatDirectory::Root => {
                for index in 0..self.volume.root_directory_sectors {
                    let lba = self.volume.root_directory_lba() + index as u64;
                    self.device
                        .read_blocks(lba, &mut sector)
                        .map_err(Fat16Error::Device)?;
                    if let Some(found) = find_entry_in_sector(&sector, lba, short_name) {
                        return Ok(Some(found));
                    }
                    if sector.as_chunks::<32>().0.iter().any(|entry| entry[0] == 0) {
                        return Ok(None);
                    }
                }
                Ok(None)
            }
            FatDirectory::Cluster(mut current) => {
                let mut slow = Some(current);
                let mut fast = Some(current);
                for _ in 0..self.volume.cluster_count {
                    let base = self.cluster_lba(current)?;
                    for index in 0..self.volume.sectors_per_cluster {
                        let lba = base + index as u64;
                        self.device
                            .read_blocks(lba, &mut sector)
                            .map_err(Fat16Error::Device)?;
                        if let Some(found) = find_entry_in_sector(&sector, lba, short_name) {
                            return Ok(Some(found));
                        }
                        if sector.as_chunks::<32>().0.iter().any(|entry| entry[0] == 0) {
                            return Ok(None);
                        }
                    }
                    let Some(next) = self.next_cluster(current)? else {
                        return Ok(None);
                    };
                    current = next;
                    slow = match slow {
                        Some(cluster) => self.next_cluster(cluster)?,
                        None => None,
                    };
                    fast = match fast {
                        Some(cluster) => self.next_cluster(cluster)?,
                        None => None,
                    };
                    fast = match fast {
                        Some(cluster) => self.next_cluster(cluster)?,
                        None => None,
                    };
                    if slow.is_some() && slow == fast {
                        return Err(Fat16Error::InvalidClusterChain);
                    }
                }
                Err(Fat16Error::InvalidClusterChain)
            }
        }
    }

    fn cluster_lba(&self, cluster: u16) -> Result<u64, Fat16Error> {
        if cluster < 2 || cluster as u32 >= self.volume.cluster_count + 2 {
            return Err(Fat16Error::InvalidClusterChain);
        }
        let data_start =
            self.volume.root_directory_lba() + self.volume.root_directory_sectors as u64;
        let lba = data_start + (cluster as u64 - 2) * self.volume.sectors_per_cluster as u64;
        let end = lba + self.volume.sectors_per_cluster as u64;
        let volume_end = self.volume.partition_start as u64 + self.volume.total_sectors as u64;
        if end > volume_end {
            return Err(Fat16Error::InvalidClusterChain);
        }
        Ok(lba)
    }

    fn next_cluster(&mut self, cluster: u16) -> Result<Option<u16>, Fat16Error> {
        if cluster < 2 || cluster as u32 >= self.volume.cluster_count + 2 {
            return Err(Fat16Error::InvalidClusterChain);
        }
        let byte_offset = cluster as u32 * 2;
        let fat_lba = self.volume.partition_start as u64
            + self.volume.reserved_sectors as u64
            + (byte_offset / 512) as u64;
        let mut sector = [0u8; 512];
        self.device
            .read_blocks(fat_lba, &mut sector)
            .map_err(Fat16Error::Device)?;
        let offset = (byte_offset % 512) as usize;
        let value = u16::from_le_bytes([sector[offset], sector[offset + 1]]);
        match value {
            0xfff8..=0xffff => Ok(None),
            2..=0xffef if (value as u32) < self.volume.cluster_count + 2 => Ok(Some(value)),
            _ => Err(Fat16Error::InvalidClusterChain),
        }
    }

    fn validate_chain(&mut self, start: u16, required: u32) -> Result<(), Fat16Error> {
        if required == 0 || required > self.volume.cluster_count {
            return Err(Fat16Error::InvalidClusterChain);
        }
        let mut current = start;
        let mut slow = Some(start);
        let mut fast = Some(start);
        for index in 0..required {
            self.cluster_lba(current)?;
            if index + 1 == required {
                return Ok(());
            }
            current = self
                .next_cluster(current)?
                .ok_or(Fat16Error::InvalidClusterChain)?;
            slow = match slow {
                Some(cluster) => self.next_cluster(cluster)?,
                None => None,
            };
            fast = match fast {
                Some(cluster) => self.next_cluster(cluster)?,
                None => None,
            };
            fast = match fast {
                Some(cluster) => self.next_cluster(cluster)?,
                None => None,
            };
            if slow.is_some() && slow == fast {
                return Err(Fat16Error::InvalidClusterChain);
            }
        }
        Err(Fat16Error::InvalidClusterChain)
    }
}

impl Fat16<'_> {
    /// Create a new 8.3 file in an existing root or subdirectory.
    ///
    /// The directory must already exist and have a free entry. Data and FAT
    /// sectors are written before the directory entry, so a failed device I/O
    /// can leave allocated but unreachable clusters; callers should check the
    /// returned error and repair or reformat the volume after an interrupted write.
    pub fn create_file(&mut self, path: &[[u8; 11]], contents: &[u8]) -> Result<(), Fat16Error> {
        if path.is_empty() || path.iter().any(|name| !valid_short_name(name)) {
            return Err(Fat16Error::InvalidPath);
        }
        if contents.len() > u32::MAX as usize {
            return Err(Fat16Error::FileTooLarge);
        }
        let mut parent = FatDirectory::Root;
        for name in &path[..path.len() - 1] {
            let entry = self
                .find_entry(&parent, name)?
                .ok_or(Fat16Error::NotFound)?;
            if entry.attributes & 0x10 == 0 {
                return Err(Fat16Error::NotDirectory);
            }
            parent = FatDirectory::Cluster(entry.first_cluster);
        }
        let name = &path[path.len() - 1];
        let slot = self.find_free_directory_slot(&parent, name)?;
        let bytes_per_cluster = self.volume.sectors_per_cluster as usize * 512;
        let required_clusters = contents.len().div_ceil(bytes_per_cluster);
        if required_clusters > self.volume.cluster_count as usize
            || self.free_cluster_count()? < required_clusters as u32
        {
            return Err(Fat16Error::NoSpace);
        }

        let mut first_cluster = 0u16;
        let mut previous_cluster = None;
        let mut next_search = 2u32;
        let mut content_offset = 0usize;
        for _ in 0..required_clusters {
            let cluster = self
                .find_free_cluster_from(next_search)?
                .ok_or(Fat16Error::NoSpace)?;
            next_search = cluster as u32 + 1;
            let end = (content_offset + bytes_per_cluster).min(contents.len());
            self.write_cluster_data(cluster, &contents[content_offset..end])?;
            self.write_fat_entry(cluster, 0xfff8)?;
            if let Some(previous) = previous_cluster {
                self.write_fat_entry(previous, cluster)?;
            } else {
                first_cluster = cluster;
            }
            previous_cluster = Some(cluster);
            content_offset = end;
        }

        self.write_directory_entry(slot, name, 0x20, first_cluster, contents.len() as u32)
    }

    /// Replace the contents of an existing regular file using copy-on-write clusters.
    ///
    /// The old directory entry remains intact until all new data and FAT links are written.
    /// If storage fails before publication, newly allocated clusters can leak. A failure while
    /// reclaiming the old chain happens after the new contents have become visible.
    pub fn replace_file(&mut self, path: &[[u8; 11]], contents: &[u8]) -> Result<(), Fat16Error> {
        if path.is_empty() || path.iter().any(|name| !valid_short_name(name)) {
            return Err(Fat16Error::InvalidPath);
        }
        if contents.len() > u32::MAX as usize {
            return Err(Fat16Error::FileTooLarge);
        }
        let mut parent = FatDirectory::Root;
        for name in &path[..path.len() - 1] {
            let entry = self
                .find_entry(&parent, name)?
                .ok_or(Fat16Error::NotFound)?;
            if entry.attributes & 0x10 == 0 {
                return Err(Fat16Error::NotDirectory);
            }
            parent = FatDirectory::Cluster(entry.first_cluster);
        }
        let name = &path[path.len() - 1];
        let (slot, existing) = self
            .find_entry_slot(&parent, name)?
            .ok_or(Fat16Error::NotFound)?;
        if existing.attributes & 0x10 != 0 {
            return Err(Fat16Error::IsDirectory);
        }
        let old_cluster_count = self.count_file_clusters(existing)?;

        let bytes_per_cluster = self.volume.sectors_per_cluster as usize * 512;
        let required_clusters = contents.len().div_ceil(bytes_per_cluster);
        if required_clusters > self.volume.cluster_count as usize
            || self.free_cluster_count()? < required_clusters as u32
        {
            return Err(Fat16Error::NoSpace);
        }

        let mut first_cluster = 0u16;
        let mut previous_cluster = None;
        let mut next_search = 2u32;
        let mut content_offset = 0usize;
        for _ in 0..required_clusters {
            let cluster = self
                .find_free_cluster_from(next_search)?
                .ok_or(Fat16Error::NoSpace)?;
            next_search = cluster as u32 + 1;
            let end = (content_offset + bytes_per_cluster).min(contents.len());
            self.write_cluster_data(cluster, &contents[content_offset..end])?;
            self.write_fat_entry(cluster, 0xfff8)?;
            if let Some(previous) = previous_cluster {
                self.write_fat_entry(previous, cluster)?;
            } else {
                first_cluster = cluster;
            }
            previous_cluster = Some(cluster);
            content_offset = end;
        }

        self.update_file_directory_entry(slot, first_cluster, contents.len() as u32)?;
        let mut current = existing.first_cluster;
        for _ in 0..old_cluster_count {
            let next = self.next_cluster(current)?;
            self.write_fat_entry(current, 0)?;
            match next {
                Some(cluster) => current = cluster,
                None => break,
            }
        }
        Ok(())
    }

    fn count_file_clusters(&mut self, entry: FatDirectoryEntry) -> Result<u32, Fat16Error> {
        if entry.first_cluster == 0 {
            return if entry.file_size == 0 {
                Ok(0)
            } else {
                Err(Fat16Error::InvalidClusterChain)
            };
        }
        let bytes_per_cluster = self.volume.sectors_per_cluster as u64 * 512;
        let required = u64::from(entry.file_size).div_ceil(bytes_per_cluster);
        let mut current = entry.first_cluster;
        let mut count = 0u32;
        for _ in 0..self.volume.cluster_count {
            self.cluster_lba(current)?;
            count += 1;
            match self.next_cluster(current)? {
                Some(next) => current = next,
                None => {
                    return if u64::from(count) >= required {
                        Ok(count)
                    } else {
                        Err(Fat16Error::InvalidClusterChain)
                    };
                }
            }
        }
        Err(Fat16Error::InvalidClusterChain)
    }

    fn update_file_directory_entry(
        &mut self,
        slot: DirectorySlot,
        first_cluster: u16,
        file_size: u32,
    ) -> Result<(), Fat16Error> {
        let mut sector = [0u8; 512];
        self.device
            .read_blocks(slot.lba, &mut sector)
            .map_err(Fat16Error::Device)?;
        let entry = &mut sector[slot.offset..slot.offset + 32];
        entry[26..28].copy_from_slice(&first_cluster.to_le_bytes());
        entry[28..32].copy_from_slice(&file_size.to_le_bytes());
        self.device
            .write_blocks(slot.lba, &sector)
            .map_err(Fat16Error::Device)
    }

    /// Create an 8.3 directory in an existing directory, including `.` and `..` entries.
    pub fn create_directory(&mut self, path: &[[u8; 11]]) -> Result<(), Fat16Error> {
        if path.is_empty() || path.iter().any(|name| !valid_short_name(name)) {
            return Err(Fat16Error::InvalidPath);
        }
        let mut parent = FatDirectory::Root;
        for name in &path[..path.len() - 1] {
            let entry = self
                .find_entry(&parent, name)?
                .ok_or(Fat16Error::NotFound)?;
            if entry.attributes & 0x10 == 0 {
                return Err(Fat16Error::NotDirectory);
            }
            parent = FatDirectory::Cluster(entry.first_cluster);
        }
        let name = &path[path.len() - 1];
        let slot = self.find_free_directory_slot(&parent, name)?;
        if self.free_cluster_count()? == 0 {
            return Err(Fat16Error::NoSpace);
        }
        let cluster = self.find_free_cluster_from(2)?.ok_or(Fat16Error::NoSpace)?;
        let parent_cluster = match parent {
            FatDirectory::Root => 0,
            FatDirectory::Cluster(value) => value,
        };
        let mut entries = [0u8; 64];
        initialize_dot_entry(&mut entries[..32], b".          ", cluster);
        initialize_dot_entry(&mut entries[32..], b"..         ", parent_cluster);
        self.write_cluster_data(cluster, &entries)?;
        self.write_fat_entry(cluster, 0xfff8)?;
        self.write_directory_entry(slot, name, 0x10, cluster, 0)
    }

    /// Delete a regular file and release its FAT16 cluster chain.
    ///
    /// The directory entry is marked deleted before its clusters are freed, so
    /// an I/O error during FAT updates can leak space but cannot leave a live
    /// file entry pointing at clusters that have already been reallocated.
    pub fn delete_file(&mut self, path: &[[u8; 11]]) -> Result<(), Fat16Error> {
        if path.is_empty() || path.iter().any(|name| !valid_short_name(name)) {
            return Err(Fat16Error::InvalidPath);
        }
        let mut parent = FatDirectory::Root;
        for name in &path[..path.len() - 1] {
            let entry = self
                .find_entry(&parent, name)?
                .ok_or(Fat16Error::NotFound)?;
            if entry.attributes & 0x10 == 0 {
                return Err(Fat16Error::NotDirectory);
            }
            parent = FatDirectory::Cluster(entry.first_cluster);
        }
        let (slot, entry) = self
            .find_entry_slot(&parent, &path[path.len() - 1])?
            .ok_or(Fat16Error::NotFound)?;
        if entry.attributes & 0x10 != 0 {
            return Err(Fat16Error::IsDirectory);
        }

        let mut cluster_count = 0u32;
        if entry.first_cluster != 0 {
            let mut current = entry.first_cluster;
            let mut slow = Some(current);
            let mut fast = Some(current);
            loop {
                self.cluster_lba(current)?;
                cluster_count += 1;
                if cluster_count > self.volume.cluster_count {
                    return Err(Fat16Error::InvalidClusterChain);
                }
                let Some(next) = self.next_cluster(current)? else {
                    break;
                };
                current = next;
                slow = match slow {
                    Some(cluster) => self.next_cluster(cluster)?,
                    None => None,
                };
                fast = match fast {
                    Some(cluster) => self.next_cluster(cluster)?,
                    None => None,
                };
                fast = match fast {
                    Some(cluster) => self.next_cluster(cluster)?,
                    None => None,
                };
                if slow.is_some() && slow == fast {
                    return Err(Fat16Error::InvalidClusterChain);
                }
            }
        } else if entry.file_size != 0 {
            return Err(Fat16Error::InvalidClusterChain);
        }

        self.mark_directory_entry_deleted(slot)?;
        let mut current = entry.first_cluster;
        while current != 0 {
            let next = self.next_cluster(current)?;
            self.write_fat_entry(current, 0)?;
            match next {
                Some(cluster) => current = cluster,
                None => break,
            }
        }
        Ok(())
    }

    fn mark_directory_entry_deleted(&mut self, slot: DirectorySlot) -> Result<(), Fat16Error> {
        let mut sector = [0u8; 512];
        self.device
            .read_blocks(slot.lba, &mut sector)
            .map_err(Fat16Error::Device)?;
        sector[slot.offset] = 0xe5;
        self.device
            .write_blocks(slot.lba, &sector)
            .map_err(Fat16Error::Device)
    }

    /// Remove an empty FAT16 directory and release its cluster chain.
    pub fn remove_empty_directory(&mut self, path: &[[u8; 11]]) -> Result<(), Fat16Error> {
        if path.is_empty() || path.iter().any(|name| !valid_short_name(name)) {
            return Err(Fat16Error::InvalidPath);
        }
        let mut parent = FatDirectory::Root;
        for name in &path[..path.len() - 1] {
            let entry = self
                .find_entry(&parent, name)?
                .ok_or(Fat16Error::NotFound)?;
            if entry.attributes & 0x10 == 0 {
                return Err(Fat16Error::NotDirectory);
            }
            parent = FatDirectory::Cluster(entry.first_cluster);
        }
        let (slot, entry) = self
            .find_entry_slot(&parent, &path[path.len() - 1])?
            .ok_or(Fat16Error::NotFound)?;
        if entry.attributes & 0x10 == 0 {
            return Err(Fat16Error::NotDirectory);
        }

        let mut current = entry.first_cluster;
        let mut slow = Some(current);
        let mut fast = Some(current);
        let mut cluster_count = 0u32;
        let mut end_marker_seen = false;
        loop {
            let base = self.cluster_lba(current)?;
            cluster_count += 1;
            if cluster_count > self.volume.cluster_count {
                return Err(Fat16Error::InvalidClusterChain);
            }
            let mut sector = [0u8; 512];
            for index in 0..self.volume.sectors_per_cluster {
                self.device
                    .read_blocks(base + index as u64, &mut sector)
                    .map_err(Fat16Error::Device)?;
                for raw in sector.as_chunks::<32>().0 {
                    if end_marker_seen {
                        break;
                    }
                    if raw[0] == 0 {
                        end_marker_seen = true;
                    } else if raw[0] != 0xe5 && !is_dot_directory_entry(raw) {
                        return Err(Fat16Error::DirectoryNotEmpty);
                    }
                }
            }
            let Some(next) = self.next_cluster(current)? else {
                break;
            };
            current = next;
            slow = match slow {
                Some(cluster) => self.next_cluster(cluster)?,
                None => None,
            };
            fast = match fast {
                Some(cluster) => self.next_cluster(cluster)?,
                None => None,
            };
            fast = match fast {
                Some(cluster) => self.next_cluster(cluster)?,
                None => None,
            };
            if slow.is_some() && slow == fast {
                return Err(Fat16Error::InvalidClusterChain);
            }
        }

        self.mark_directory_entry_deleted(slot)?;
        let mut current = entry.first_cluster;
        loop {
            let next = self.next_cluster(current)?;
            self.write_fat_entry(current, 0)?;
            match next {
                Some(cluster) => current = cluster,
                None => break,
            }
        }
        Ok(())
    }

    /// Rename a regular file within its current directory using an 8.3 name.
    ///
    /// Updating the name in the existing directory entry preserves the file's
    /// cluster chain and is committed with one sector write. Moving files
    /// between directories is not supported by this operation.
    pub fn rename_file(
        &mut self,
        source: &[[u8; 11]],
        destination: &[[u8; 11]],
    ) -> Result<(), Fat16Error> {
        if source.is_empty()
            || destination.is_empty()
            || source
                .iter()
                .chain(destination)
                .any(|name| !valid_short_name(name))
        {
            return Err(Fat16Error::InvalidPath);
        }
        let mut source_parent = FatDirectory::Root;
        for name in &source[..source.len() - 1] {
            let entry = self
                .find_entry(&source_parent, name)?
                .ok_or(Fat16Error::NotFound)?;
            if entry.attributes & 0x10 == 0 {
                return Err(Fat16Error::NotDirectory);
            }
            source_parent = FatDirectory::Cluster(entry.first_cluster);
        }
        let mut destination_parent = FatDirectory::Root;
        for name in &destination[..destination.len() - 1] {
            let entry = self
                .find_entry(&destination_parent, name)?
                .ok_or(Fat16Error::NotFound)?;
            if entry.attributes & 0x10 == 0 {
                return Err(Fat16Error::NotDirectory);
            }
            destination_parent = FatDirectory::Cluster(entry.first_cluster);
        }
        if source_parent != destination_parent {
            return Err(Fat16Error::CrossDirectoryRenameUnsupported);
        }

        let source_name = &source[source.len() - 1];
        let destination_name = &destination[destination.len() - 1];
        let (slot, entry) = self
            .find_entry_slot(&source_parent, source_name)?
            .ok_or(Fat16Error::NotFound)?;
        if entry.attributes & 0x10 != 0 {
            return Err(Fat16Error::IsDirectory);
        }
        if source_name == destination_name {
            return Ok(());
        }
        if self
            .find_entry_slot(&destination_parent, destination_name)?
            .is_some()
        {
            return Err(Fat16Error::AlreadyExists);
        }

        let mut sector = [0u8; 512];
        self.device
            .read_blocks(slot.lba, &mut sector)
            .map_err(Fat16Error::Device)?;
        sector[slot.offset..slot.offset + 11].copy_from_slice(destination_name);
        self.device
            .write_blocks(slot.lba, &sector)
            .map_err(Fat16Error::Device)
    }

    fn write_directory_entry(
        &mut self,
        slot: DirectorySlot,
        short_name: &[u8; 11],
        attributes: u8,
        first_cluster: u16,
        file_size: u32,
    ) -> Result<(), Fat16Error> {
        let mut sector = [0u8; 512];
        self.device
            .read_blocks(slot.lba, &mut sector)
            .map_err(Fat16Error::Device)?;
        let entry = &mut sector[slot.offset..slot.offset + 32];
        entry.fill(0);
        entry[..11].copy_from_slice(short_name);
        entry[11] = attributes;
        entry[26..28].copy_from_slice(&first_cluster.to_le_bytes());
        entry[28..32].copy_from_slice(&file_size.to_le_bytes());
        self.device
            .write_blocks(slot.lba, &sector)
            .map_err(Fat16Error::Device)
    }

    fn find_free_directory_slot(
        &mut self,
        directory: &FatDirectory,
        short_name: &[u8; 11],
    ) -> Result<DirectorySlot, Fat16Error> {
        let mut sector = [0u8; 512];
        let mut deleted_slot = None;
        match *directory {
            FatDirectory::Root => {
                for index in 0..self.volume.root_directory_sectors {
                    let lba = self.volume.root_directory_lba() + index as u64;
                    self.device
                        .read_blocks(lba, &mut sector)
                        .map_err(Fat16Error::Device)?;
                    if let Some(slot) =
                        scan_directory_sector(&sector, lba, short_name, &mut deleted_slot)?
                    {
                        return Ok(slot);
                    }
                    if sector.as_chunks::<32>().0.iter().any(|entry| entry[0] == 0) {
                        return deleted_slot.ok_or(Fat16Error::DirectoryFull);
                    }
                }
                deleted_slot.ok_or(Fat16Error::DirectoryFull)
            }
            FatDirectory::Cluster(mut current) => {
                let mut slow = Some(current);
                let mut fast = Some(current);
                for _ in 0..self.volume.cluster_count {
                    let base = self.cluster_lba(current)?;
                    for index in 0..self.volume.sectors_per_cluster {
                        let lba = base + index as u64;
                        self.device
                            .read_blocks(lba, &mut sector)
                            .map_err(Fat16Error::Device)?;
                        if let Some(slot) =
                            scan_directory_sector(&sector, lba, short_name, &mut deleted_slot)?
                        {
                            return Ok(slot);
                        }
                        if sector.as_chunks::<32>().0.iter().any(|entry| entry[0] == 0) {
                            return deleted_slot.ok_or(Fat16Error::DirectoryFull);
                        }
                    }
                    let Some(next) = self.next_cluster(current)? else {
                        return match deleted_slot {
                            Some(slot) => Ok(slot),
                            None => self.extend_directory_cluster(current),
                        };
                    };
                    current = next;
                    slow = match slow {
                        Some(cluster) => self.next_cluster(cluster)?,
                        None => None,
                    };
                    fast = match fast {
                        Some(cluster) => self.next_cluster(cluster)?,
                        None => None,
                    };
                    fast = match fast {
                        Some(cluster) => self.next_cluster(cluster)?,
                        None => None,
                    };
                    if slow.is_some() && slow == fast {
                        return Err(Fat16Error::InvalidClusterChain);
                    }
                }
                Err(Fat16Error::InvalidClusterChain)
            }
        }
    }

    fn extend_directory_cluster(&mut self, tail: u16) -> Result<DirectorySlot, Fat16Error> {
        let cluster = self.find_free_cluster_from(2)?.ok_or(Fat16Error::NoSpace)?;
        self.write_cluster_data(cluster, &[])?;
        self.write_fat_entry(cluster, 0xfff8)?;
        self.write_fat_entry(tail, cluster)?;
        Ok(DirectorySlot {
            lba: self.cluster_lba(cluster)?,
            offset: 0,
        })
    }

    fn free_cluster_count(&mut self) -> Result<u32, Fat16Error> {
        let mut loaded_sector = u32::MAX;
        let mut sector = [0u8; 512];
        let mut free = 0u32;
        for cluster in 2..self.volume.cluster_count + 2 {
            let byte_offset = cluster * 2;
            let fat_sector = byte_offset / 512;
            if fat_sector != loaded_sector {
                let lba = self.volume.partition_start as u64
                    + self.volume.reserved_sectors as u64
                    + fat_sector as u64;
                self.device
                    .read_blocks(lba, &mut sector)
                    .map_err(Fat16Error::Device)?;
                loaded_sector = fat_sector;
            }
            let offset = (byte_offset % 512) as usize;
            if sector[offset] == 0 && sector[offset + 1] == 0 {
                free += 1;
            }
        }
        Ok(free)
    }

    fn find_free_cluster_from(&mut self, start: u32) -> Result<Option<u16>, Fat16Error> {
        if start >= self.volume.cluster_count + 2 {
            return Ok(None);
        }
        let mut loaded_sector = u32::MAX;
        let mut sector = [0u8; 512];
        for cluster in start.max(2)..self.volume.cluster_count + 2 {
            let byte_offset = cluster * 2;
            let fat_sector = byte_offset / 512;
            if fat_sector != loaded_sector {
                let lba = self.volume.partition_start as u64
                    + self.volume.reserved_sectors as u64
                    + fat_sector as u64;
                self.device
                    .read_blocks(lba, &mut sector)
                    .map_err(Fat16Error::Device)?;
                loaded_sector = fat_sector;
            }
            let offset = (byte_offset % 512) as usize;
            if sector[offset] == 0 && sector[offset + 1] == 0 {
                return Ok(Some(cluster as u16));
            }
        }
        Ok(None)
    }

    fn write_fat_entry(&mut self, cluster: u16, value: u16) -> Result<(), Fat16Error> {
        let byte_offset = cluster as u32 * 2;
        let relative_sector = byte_offset / 512;
        let offset = (byte_offset % 512) as usize;
        for fat in 0..self.volume.fat_count {
            let lba = self.volume.partition_start as u64
                + self.volume.reserved_sectors as u64
                + fat as u64 * self.volume.sectors_per_fat as u64
                + relative_sector as u64;
            let mut sector = [0u8; 512];
            self.device
                .read_blocks(lba, &mut sector)
                .map_err(Fat16Error::Device)?;
            sector[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
            self.device
                .write_blocks(lba, &sector)
                .map_err(Fat16Error::Device)?;
        }
        Ok(())
    }

    fn write_cluster_data(&mut self, cluster: u16, contents: &[u8]) -> Result<(), Fat16Error> {
        let base_lba = self.cluster_lba(cluster)?;
        let sector_count = self.volume.sectors_per_cluster;
        for index in 0..sector_count {
            let start = index as usize * 512;
            let bytes = contents.get(start..).unwrap_or(&[]);
            let count = bytes.len().min(512);
            let mut sector = [0u8; 512];
            sector[..count].copy_from_slice(&bytes[..count]);
            self.device
                .write_blocks(base_lba + index as u64, &sector)
                .map_err(Fat16Error::Device)?;
        }
        Ok(())
    }
}

fn scan_directory_sector(
    sector: &[u8; 512],
    lba: u64,
    short_name: &[u8; 11],
    deleted_slot: &mut Option<DirectorySlot>,
) -> Result<Option<DirectorySlot>, Fat16Error> {
    for (index, raw) in sector.as_chunks::<32>().0.iter().enumerate() {
        if raw[0] == 0 {
            return Ok(Some(deleted_slot.unwrap_or(DirectorySlot {
                lba,
                offset: index * 32,
            })));
        }
        if raw[0] == 0xe5 {
            deleted_slot.get_or_insert(DirectorySlot {
                lba,
                offset: index * 32,
            });
            continue;
        }
        if let Some(entry) = parse_fat_directory_entry(raw)
            && &entry.short_name == short_name
        {
            return Err(Fat16Error::AlreadyExists);
        }
    }
    Ok(None)
}

fn initialize_dot_entry(entry: &mut [u8], name: &[u8; 11], cluster: u16) {
    entry.fill(0);
    entry[..11].copy_from_slice(name);
    entry[11] = 0x10;
    entry[26..28].copy_from_slice(&cluster.to_le_bytes());
}

fn find_short_name(sector: &[u8; 512], name: &[u8; 11]) -> Option<Option<FatDirectoryEntry>> {
    for raw in sector.as_chunks::<32>().0 {
        if raw[0] == 0 {
            return Some(None);
        }
        if let Some(entry) = parse_fat_directory_entry(raw)
            && &entry.short_name == name
        {
            return Some(Some(entry));
        }
    }
    None
}

fn append_directory_entries(
    sector: &[u8; 512],
    output: &mut [FatDirectoryEntry],
    count: &mut usize,
) -> Result<bool, Fat16Error> {
    for raw in sector.as_chunks::<32>().0 {
        if raw[0] == 0 {
            return Ok(true);
        }
        if is_dot_directory_entry(raw) {
            continue;
        }
        if let Some(entry) = parse_fat_directory_entry(raw) {
            if *count == output.len() {
                return Err(Fat16Error::BufferTooSmall);
            }
            output[*count] = entry;
            *count += 1;
        }
    }
    Ok(false)
}

fn find_entry_in_sector(
    sector: &[u8; 512],
    lba: u64,
    name: &[u8; 11],
) -> Option<(DirectorySlot, FatDirectoryEntry)> {
    for (index, raw) in sector.as_chunks::<32>().0.iter().enumerate() {
        if raw[0] == 0 {
            return None;
        }
        if let Some(entry) = parse_fat_directory_entry(raw)
            && &entry.short_name == name
        {
            return Some((
                DirectorySlot {
                    lba,
                    offset: index * 32,
                },
                entry,
            ));
        }
    }
    None
}

fn is_dot_directory_entry(raw: &[u8; 32]) -> bool {
    &raw[..11] == b".          " || &raw[..11] == b"..         "
}

fn valid_short_name(name: &[u8; 11]) -> bool {
    fn valid_char(byte: u8) -> bool {
        byte.is_ascii_uppercase()
            || byte.is_ascii_digit()
            || matches!(
                byte,
                b'!' | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'-'
                    | b'@'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'{'
                    | b'}'
                    | b'~'
            )
    }
    let valid_part = |part: &[u8]| {
        let mut padding = false;
        for byte in part {
            if *byte == b' ' {
                padding = true;
            } else if padding || !valid_char(*byte) {
                return false;
            }
        }
        true
    };
    name[0] != b' ' && valid_part(&name[..8]) && valid_part(&name[8..])
}

/// Build a PCI configuration mechanism #1 address for an aligned register.
pub fn pci_config_address(bus: u8, device: u8, function: u8, offset: u8) -> Option<u32> {
    if device >= 32 || function >= 8 || offset > 0xfc || offset & 3 != 0 {
        return None;
    }
    Some(
        0x8000_0000
            | ((bus as u32) << 16)
            | ((device as u32) << 11)
            | ((function as u32) << 8)
            | offset as u32,
    )
}

/// Decode common PCI configuration header dwords and bridge bus numbers.
pub fn decode_pci_function(
    address: PciAddress,
    id: u32,
    class_revision: u32,
    header_types: u32,
    bridge_buses: u32,
) -> Option<PciFunction> {
    let vendor_id = id as u16;
    if vendor_id == u16::MAX {
        return None;
    }
    let class_code = (class_revision >> 24) as u8;
    let subclass = (class_revision >> 16) as u8;
    let is_pci_bridge = class_code == 0x06 && subclass == 0x04;
    let secondary = (bridge_buses >> 8) as u8;
    let subordinate = (bridge_buses >> 16) as u8;
    Some(PciFunction {
        address,
        vendor_id,
        device_id: (id >> 16) as u16,
        revision: class_revision as u8,
        programming_interface: (class_revision >> 8) as u8,
        subclass,
        class_code,
        header_type: (header_types >> 16) as u8,
        secondary_bus: if is_pci_bridge && secondary != 0 && secondary <= subordinate {
            Some(secondary)
        } else {
            None
        },
    })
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
        AtaIdentify, BlockDevice, BlockError, BlockGeometry, Fat16, Fat16Error, Fat16Volume,
        FatDirectoryEntry, FrameTable, FrameTableError, MbrPartition, PciAddress, Ps2MouseDecoder,
        Set1Decoder, decode_pci_function, parse_ata_identify, parse_efi_memory_descriptor,
        parse_fat_directory_entry, parse_fat16_bpb, parse_mbr_partition, pci_config_address,
        pit_divisor_for_frequency,
    };

    struct SparseDisk {
        sectors: [(u64, [u8; 512]); 16],
    }

    impl SparseDisk {
        fn new() -> Self {
            Self {
                sectors: [(u64::MAX, [0; 512]); 16],
            }
        }

        fn set_sector(&mut self, lba: u64, data: [u8; 512]) {
            let slot = self
                .sectors
                .iter_mut()
                .find(|(sector_lba, _)| *sector_lba == u64::MAX)
                .unwrap();
            *slot = (lba, data);
        }

        fn make_fat16() -> Self {
            let mut disk = Self::new();
            let mut mbr = [0u8; 512];
            mbr[450] = 0x06;
            mbr[454..458].copy_from_slice(&1u32.to_le_bytes());
            mbr[458..462].copy_from_slice(&4104u32.to_le_bytes());
            mbr[510] = 0x55;
            mbr[511] = 0xaa;
            disk.set_sector(0, mbr);

            let mut bpb = [0u8; 512];
            bpb[11..13].copy_from_slice(&512u16.to_le_bytes());
            bpb[13] = 1;
            bpb[14..16].copy_from_slice(&1u16.to_le_bytes());
            bpb[16] = 1;
            bpb[17..19].copy_from_slice(&16u16.to_le_bytes());
            bpb[32..36].copy_from_slice(&4104u32.to_le_bytes());
            bpb[22..24].copy_from_slice(&16u16.to_le_bytes());
            bpb[510] = 0x55;
            bpb[511] = 0xaa;
            disk.set_sector(1, bpb);

            let mut fat = [0u8; 512];
            for (cluster, next) in [(4usize, 0xffffu16), (5, 6), (6, 0xfff8)] {
                fat[cluster * 2..cluster * 2 + 2].copy_from_slice(&next.to_le_bytes());
            }
            disk.set_sector(2, fat);

            let mut root = [0u8; 512];
            root[..11].copy_from_slice(b"DIR        ");
            root[11] = 0x10;
            root[26..28].copy_from_slice(&4u16.to_le_bytes());
            disk.set_sector(18, root);

            let mut directory = [0u8; 512];
            directory[..11].copy_from_slice(b"TEST    TXT");
            directory[11] = 0x20;
            directory[26..28].copy_from_slice(&5u16.to_le_bytes());
            directory[28..32].copy_from_slice(&600u32.to_le_bytes());
            disk.set_sector(21, directory);

            disk.set_sector(22, [b'A'; 512]);
            disk.set_sector(23, [b'B'; 512]);
            disk
        }
    }

    impl BlockDevice for SparseDisk {
        fn geometry(&self) -> BlockGeometry {
            BlockGeometry::new(4105, 512).unwrap()
        }

        fn read_blocks(&mut self, start: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
            self.geometry().validate_transfer(start, buffer.len())?;
            for (index, sector) in buffer.chunks_exact_mut(512).enumerate() {
                let lba = start + index as u64;
                match self
                    .sectors
                    .iter()
                    .find(|(stored_lba, _)| *stored_lba == lba)
                {
                    Some((_, data)) => sector.copy_from_slice(data),
                    None => sector.fill(0),
                }
            }
            Ok(())
        }

        fn write_blocks(&mut self, start: u64, buffer: &[u8]) -> Result<(), BlockError> {
            self.geometry().validate_transfer(start, buffer.len())?;
            for (index, sector) in buffer.chunks_exact(512).enumerate() {
                let lba = start + index as u64;
                let slot = if let Some(slot) =
                    self.sectors.iter_mut().find(|(stored, _)| *stored == lba)
                {
                    slot
                } else {
                    self.sectors
                        .iter_mut()
                        .find(|(stored, _)| *stored == u64::MAX)
                        .ok_or(BlockError::DeviceFailure)?
                };
                slot.0 = lba;
                slot.1.copy_from_slice(sector);
            }
            Ok(())
        }
    }

    #[test]
    fn fat16_reads_file_through_directory_and_cluster_chain() {
        let mut disk = SparseDisk::make_fat16();
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        let path = [*b"DIR        ", *b"TEST    TXT"];
        let mut contents = [0u8; 600];
        assert_eq!(filesystem.read_file(&path, &mut contents), Ok(600));
        assert!(contents[..512].iter().all(|byte| *byte == b'A'));
        assert!(contents[512..].iter().all(|byte| *byte == b'B'));
    }

    #[test]
    fn fat16_lists_root_and_nested_directory_entries_with_explicit_bounds() {
        let mut disk = SparseDisk::make_fat16();
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        let mut entries = [FatDirectoryEntry::default(); 4];

        assert_eq!(filesystem.list_directory(&[], &mut entries), Ok(1));
        assert_eq!(entries[0].short_name, *b"DIR        ");
        assert_eq!(entries[0].attributes & 0x10, 0x10);

        assert_eq!(
            filesystem.list_directory(&[*b"DIR        "], &mut entries),
            Ok(1)
        );
        assert_eq!(entries[0].short_name, *b"TEST    TXT");
        assert_eq!(entries[0].file_size, 600);
        assert_eq!(
            filesystem.list_directory(&[*b"DIR        "], &mut []),
            Err(Fat16Error::BufferTooSmall)
        );
        assert_eq!(
            filesystem.list_directory(&[*b"DIR        ", *b"TEST    TXT"], &mut entries),
            Err(Fat16Error::NotDirectory)
        );
        assert_eq!(
            filesystem.list_directory(&[*b"BAD/NAME   "], &mut entries),
            Err(Fat16Error::InvalidPath)
        );
        let empty = [*b"EMPTY      "];
        assert_eq!(filesystem.create_directory(&empty), Ok(()));
        assert_eq!(filesystem.list_directory(&empty, &mut []), Ok(0));
    }

    #[test]
    fn fat16_directory_listing_rejects_a_cyclic_cluster_chain() {
        let mut disk = SparseDisk::make_fat16();
        let fat = &mut disk
            .sectors
            .iter_mut()
            .find(|(lba, _)| *lba == 2)
            .unwrap()
            .1;
        fat[8..10].copy_from_slice(&4u16.to_le_bytes());
        let directory = &mut disk
            .sectors
            .iter_mut()
            .find(|(lba, _)| *lba == 21)
            .unwrap()
            .1;
        for entry in directory[32..].chunks_exact_mut(32) {
            entry[0] = 0xe5;
        }

        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        let mut entries = [FatDirectoryEntry::default(); 4];
        assert_eq!(
            filesystem.list_directory(&[*b"DIR        "], &mut entries),
            Err(Fat16Error::InvalidClusterChain)
        );
    }

    #[test]
    fn fat16_file_read_rejects_small_buffers_missing_paths_and_bad_chains() {
        let mut disk = SparseDisk::make_fat16();
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        let path = [*b"DIR        ", *b"TEST    TXT"];
        assert_eq!(
            filesystem.read_file(&path, &mut [0u8; 599]),
            Err(Fat16Error::BufferTooSmall)
        );
        assert_eq!(
            filesystem.read_file(&[*b"MISSING TXT"], &mut [0u8; 1]),
            Err(Fat16Error::NotFound)
        );
        assert_eq!(
            filesystem.read_file(&[*b"BAD/NAME   "], &mut [0u8; 1]),
            Err(Fat16Error::InvalidPath)
        );
        drop(filesystem);

        let mut disk = SparseDisk::make_fat16();
        let fat = &mut disk
            .sectors
            .iter_mut()
            .find(|(lba, _)| *lba == 2)
            .unwrap()
            .1;
        fat[10..12].copy_from_slice(&5u16.to_le_bytes());
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        assert_eq!(
            filesystem.read_file(&path, &mut [0u8; 600]),
            Err(Fat16Error::InvalidClusterChain)
        );
    }

    #[test]
    fn fat16_creates_new_file_and_round_trips_contents() {
        let mut disk = SparseDisk::make_fat16();
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        let path = [*b"NEWFILE TXT"];
        let contents = [b'Z'; 600];
        assert_eq!(filesystem.create_file(&path, &contents), Ok(()));
        let mut readback = [0u8; 600];
        assert_eq!(filesystem.read_file(&path, &mut readback), Ok(600));
        assert_eq!(readback, contents);
        assert_eq!(
            filesystem.create_file(&path, b"duplicate"),
            Err(Fat16Error::AlreadyExists)
        );
        let empty_path = [*b"EMPTY      "];
        assert_eq!(filesystem.create_file(&empty_path, b""), Ok(()));
        assert_eq!(filesystem.read_file(&empty_path, &mut []), Ok(0));
    }

    #[test]
    fn fat16_replaces_file_contents_and_reclaims_old_clusters() {
        let mut disk = SparseDisk::make_fat16();
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        let path = [*b"DIR        ", *b"TEST    TXT"];
        let initial_free_clusters = filesystem.free_cluster_count().unwrap();
        let expanded = [b'N'; 1500];
        assert_eq!(filesystem.replace_file(&path, &expanded), Ok(()));
        let after_expand = filesystem.free_cluster_count().unwrap();
        assert_eq!(after_expand, initial_free_clusters - 1);
        let mut readback = [0u8; 1500];
        assert_eq!(filesystem.read_file(&path, &mut readback), Ok(1500));
        assert_eq!(readback, expanded);

        assert_eq!(filesystem.replace_file(&path, b"short"), Ok(()));
        assert_eq!(filesystem.free_cluster_count().unwrap(), after_expand + 2);
        let mut short = [0u8; 5];
        assert_eq!(filesystem.read_file(&path, &mut short), Ok(5));
        assert_eq!(&short, b"short");

        assert_eq!(filesystem.replace_file(&path, b""), Ok(()));
        assert_eq!(filesystem.read_file(&path, &mut []), Ok(0));
        assert_eq!(filesystem.free_cluster_count().unwrap(), after_expand + 3);
    }

    #[test]
    fn fat16_replace_rejects_directories_missing_files_and_invalid_paths() {
        let mut disk = SparseDisk::make_fat16();
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        assert_eq!(
            filesystem.replace_file(&[*b"DIR        "], b"contents"),
            Err(Fat16Error::IsDirectory)
        );
        assert_eq!(
            filesystem.replace_file(&[*b"MISSING TXT"], b"contents"),
            Err(Fat16Error::NotFound)
        );
        assert_eq!(
            filesystem.replace_file(&[], b"contents"),
            Err(Fat16Error::InvalidPath)
        );
        assert_eq!(
            filesystem.replace_file(&[*b"BAD/NAME   "], b"contents"),
            Err(Fat16Error::InvalidPath)
        );
    }

    #[test]
    fn fat16_replace_rejects_a_cyclic_old_chain_before_allocating_new_clusters() {
        let mut disk = SparseDisk::make_fat16();
        let fat = &mut disk
            .sectors
            .iter_mut()
            .find(|(lba, _)| *lba == 2)
            .unwrap()
            .1;
        fat[12..14].copy_from_slice(&5u16.to_le_bytes());
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        let free_before = filesystem.free_cluster_count().unwrap();
        assert_eq!(
            filesystem.replace_file(&[*b"DIR        ", *b"TEST    TXT"], b"replacement"),
            Err(Fat16Error::InvalidClusterChain)
        );
        assert_eq!(filesystem.free_cluster_count().unwrap(), free_before);
    }

    #[test]
    fn fat16_creates_directory_with_dot_entries_and_nested_files() {
        let mut disk = SparseDisk::make_fat16();
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        let directory = [*b"DIR2       "];
        assert_eq!(filesystem.create_directory(&directory), Ok(()));
        assert_eq!(
            filesystem.create_directory(&directory),
            Err(Fat16Error::AlreadyExists)
        );
        let file_path = [*b"DIR2       ", *b"NOTE    TXT"];
        assert_eq!(filesystem.create_file(&file_path, b"nested"), Ok(()));
        let mut readback = [0u8; 6];
        assert_eq!(filesystem.read_file(&file_path, &mut readback), Ok(6));
        assert_eq!(&readback, b"nested");
    }

    #[test]
    fn fat16_deletes_file_and_releases_its_cluster_chain() {
        let mut disk = SparseDisk::make_fat16();
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        let path = [*b"DIR        ", *b"TEST    TXT"];
        assert_eq!(filesystem.delete_file(&path), Ok(()));
        assert_eq!(
            filesystem.read_file(&path, &mut [0u8; 600]),
            Err(Fat16Error::NotFound)
        );

        let replacement = [*b"REUSED  BIN"];
        let contents = [b'R'; 1024];
        assert_eq!(filesystem.create_file(&replacement, &contents), Ok(()));
        let mut readback = [0u8; 1024];
        assert_eq!(filesystem.read_file(&replacement, &mut readback), Ok(1024));
        assert_eq!(readback, contents);

        let empty = [*b"EMPTY      "];
        assert_eq!(filesystem.create_file(&empty, b""), Ok(()));
        assert_eq!(filesystem.delete_file(&empty), Ok(()));
        assert_eq!(
            filesystem.read_file(&empty, &mut []),
            Err(Fat16Error::NotFound)
        );
    }

    #[test]
    fn fat16_delete_file_rejects_directories_and_missing_paths() {
        let mut disk = SparseDisk::make_fat16();
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        assert_eq!(
            filesystem.delete_file(&[*b"DIR        "]),
            Err(Fat16Error::IsDirectory)
        );
        assert_eq!(
            filesystem.delete_file(&[*b"MISSING TXT"]),
            Err(Fat16Error::NotFound)
        );
        assert_eq!(
            filesystem.delete_file(&[*b"BAD/NAME   "]),
            Err(Fat16Error::InvalidPath)
        );
    }

    #[test]
    fn fat16_delete_rejects_a_cyclic_chain_before_unlinking() {
        let mut disk = SparseDisk::make_fat16();
        disk.sectors
            .iter_mut()
            .find(|(lba, _)| *lba == 2)
            .unwrap()
            .1[10..12]
            .copy_from_slice(&5u16.to_le_bytes());
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        let path = [*b"DIR        ", *b"TEST    TXT"];
        assert_eq!(
            filesystem.delete_file(&path),
            Err(Fat16Error::InvalidClusterChain)
        );
        assert!(
            filesystem
                .find_entry(&super::FatDirectory::Cluster(4), b"TEST    TXT")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn fat16_renames_file_in_place_and_preserves_contents() {
        let mut disk = SparseDisk::make_fat16();
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        let source = [*b"DIR        ", *b"TEST    TXT"];
        let destination = [*b"DIR        ", *b"RENAMED TXT"];
        assert_eq!(filesystem.rename_file(&source, &source), Ok(()));
        assert_eq!(filesystem.rename_file(&source, &destination), Ok(()));
        assert_eq!(
            filesystem.read_file(&source, &mut [0u8; 600]),
            Err(Fat16Error::NotFound)
        );
        let mut contents = [0u8; 600];
        assert_eq!(filesystem.read_file(&destination, &mut contents), Ok(600));
        assert!(contents[..512].iter().all(|byte| *byte == b'A'));
        assert!(contents[512..].iter().all(|byte| *byte == b'B'));

        let occupied = [*b"DIR        ", *b"OTHER   TXT"];
        assert_eq!(filesystem.create_file(&occupied, b"existing"), Ok(()));
        assert_eq!(
            filesystem.rename_file(&destination, &occupied),
            Err(Fat16Error::AlreadyExists)
        );
        assert_eq!(
            filesystem.rename_file(&destination, &[*b"ROOT    TXT"]),
            Err(Fat16Error::CrossDirectoryRenameUnsupported)
        );
        assert_eq!(
            filesystem.rename_file(&[*b"DIR        "], &[*b"OTHER      "]),
            Err(Fat16Error::IsDirectory)
        );
    }

    #[test]
    fn fat16_grows_a_full_subdirectory_by_linking_a_zeroed_cluster() {
        let mut disk = SparseDisk::make_fat16();
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        for index in 0..15 {
            let mut name = *b"FILE00  TXT";
            name[4] = b'0' + (index / 10) as u8;
            name[5] = b'0' + (index % 10) as u8;
            assert_eq!(
                filesystem.create_file(&[*b"DIR        ", name], b""),
                Ok(())
            );
        }
        assert_eq!(filesystem.next_cluster(4), Ok(None));

        let overflow = [*b"DIR        ", *b"OVERFLOWTXT"];
        assert_eq!(filesystem.create_file(&overflow, b""), Ok(()));
        assert_eq!(filesystem.next_cluster(4), Ok(Some(2)));
        let mut contents = [];
        assert_eq!(filesystem.read_file(&overflow, &mut contents), Ok(0));
    }

    #[test]
    fn fat16_removes_empty_directories_and_rejects_nonempty_ones() {
        let mut disk = SparseDisk::make_fat16();
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        let directory = [*b"EMPTY      "];
        assert_eq!(filesystem.create_directory(&directory), Ok(()));
        let original_cluster = filesystem
            .find_entry(&super::FatDirectory::Root, b"EMPTY      ")
            .unwrap()
            .unwrap()
            .first_cluster;
        assert_eq!(filesystem.remove_empty_directory(&directory), Ok(()));
        assert_eq!(
            filesystem.find_entry(&super::FatDirectory::Root, b"EMPTY      "),
            Ok(None)
        );

        assert_eq!(filesystem.create_directory(&directory), Ok(()));
        let reused_cluster = filesystem
            .find_entry(&super::FatDirectory::Root, b"EMPTY      ")
            .unwrap()
            .unwrap()
            .first_cluster;
        assert_eq!(reused_cluster, original_cluster);
        let file = [*b"EMPTY      ", *b"INSIDE  TXT"];
        assert_eq!(filesystem.create_file(&file, b""), Ok(()));
        assert_eq!(
            filesystem.remove_empty_directory(&directory),
            Err(Fat16Error::DirectoryNotEmpty)
        );
        assert_eq!(filesystem.delete_file(&file), Ok(()));
        assert_eq!(filesystem.remove_empty_directory(&directory), Ok(()));
        assert_eq!(
            filesystem.remove_empty_directory(&[*b"MISSING    "]),
            Err(Fat16Error::NotFound)
        );
        assert_eq!(
            filesystem.remove_empty_directory(&[*b"DIR        "]),
            Err(Fat16Error::DirectoryNotEmpty)
        );
    }

    #[test]
    fn fat16_removes_and_reclaims_a_multicluster_empty_directory() {
        let mut disk = SparseDisk::make_fat16();
        let mut filesystem = Fat16::mount(&mut disk).unwrap();
        let directory = [*b"DIR2       "];
        assert_eq!(filesystem.create_directory(&directory), Ok(()));
        for index in 0..15 {
            let mut name = *b"FILE00  TXT";
            name[4] = b'0' + (index / 10) as u8;
            name[5] = b'0' + (index % 10) as u8;
            assert_eq!(filesystem.create_file(&[directory[0], name], b""), Ok(()));
        }
        let first_cluster = filesystem
            .find_entry(&super::FatDirectory::Root, b"DIR2       ")
            .unwrap()
            .unwrap()
            .first_cluster;
        let second_cluster = filesystem.next_cluster(first_cluster).unwrap().unwrap();
        for index in 0..15 {
            let mut name = *b"FILE00  TXT";
            name[4] = b'0' + (index / 10) as u8;
            name[5] = b'0' + (index % 10) as u8;
            assert_eq!(filesystem.delete_file(&[directory[0], name]), Ok(()));
        }
        assert_eq!(filesystem.remove_empty_directory(&directory), Ok(()));

        let reuse_first = [*b"REUSE2     "];
        let reuse_second = [*b"REUSE3     "];
        assert_eq!(filesystem.create_directory(&reuse_first), Ok(()));
        assert_eq!(filesystem.create_directory(&reuse_second), Ok(()));
        assert_eq!(
            filesystem
                .find_entry(&super::FatDirectory::Root, b"REUSE2     ")
                .unwrap()
                .unwrap()
                .first_cluster,
            first_cluster
        );
        assert_eq!(
            filesystem
                .find_entry(&super::FatDirectory::Root, b"REUSE3     ")
                .unwrap()
                .unwrap()
                .first_cluster,
            second_cluster
        );
    }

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

    #[test]
    fn set1_decoder_emits_press_release_and_extended_events() {
        let mut decoder = Set1Decoder::default();
        assert_eq!(
            decoder.feed(0x1e),
            Some(super::KeyEvent {
                code: 0x1e,
                pressed: true,
                extended: false,
                ascii: Some(b'a'),
            })
        );
        assert_eq!(decoder.feed(0x9e).unwrap().ascii, None);
        assert_eq!(decoder.feed(0xe0), None);
        let right_arrow = decoder.feed(0x4d).unwrap();
        assert!(right_arrow.pressed && right_arrow.extended);
        assert_eq!(right_arrow.ascii, None);
    }

    #[test]
    fn set1_decoder_tracks_shift_and_caps_lock() {
        let mut decoder = Set1Decoder::default();
        decoder.feed(0x2a);
        assert_eq!(decoder.feed(0x1e).unwrap().ascii, Some(b'A'));
        decoder.feed(0xaa);
        decoder.feed(0x3a);
        assert_eq!(decoder.feed(0x1e).unwrap().ascii, Some(b'A'));
        decoder.feed(0x2a);
        assert_eq!(decoder.feed(0x1e).unwrap().ascii, Some(b'a'));
    }

    #[test]
    fn set1_decoder_ignores_the_complete_pause_sequence() {
        let mut decoder = Set1Decoder::default();
        for byte in [0xe1, 0x1d, 0x45, 0xe1, 0x9d, 0xc5] {
            assert_eq!(decoder.feed(byte), None);
        }
        assert_eq!(decoder.feed(0x1e).unwrap().ascii, Some(b'a'));
    }

    #[test]
    fn ps2_mouse_decoder_tracks_buttons_and_signed_deltas() {
        let mut decoder = Ps2MouseDecoder::default();
        assert_eq!(decoder.feed(0x00), None); // Not a packet header.
        assert_eq!(decoder.feed(0x19), None); // Left button, negative X.
        assert_eq!(decoder.feed(0xfe), None);
        assert_eq!(
            decoder.feed(0x03),
            Some(super::MousePacket {
                buttons: 1,
                delta_x: -2,
                delta_y: 3,
                overflow: false,
            })
        );
    }

    #[test]
    fn ps2_mouse_decoder_discards_motion_when_overflow_is_set() {
        let mut decoder = Ps2MouseDecoder::default();
        decoder.feed(0x48); // Header bit 6: X overflow.
        decoder.feed(0x7f);
        assert_eq!(
            decoder.feed(0x7f).unwrap(),
            super::MousePacket {
                buttons: 0,
                delta_x: 0,
                delta_y: 0,
                overflow: true,
            }
        );
    }

    #[test]
    fn ata_identify_parser_reads_lba48_and_4k_sector_geometry() {
        let mut data = [0u8; 512];
        let set_word = |data: &mut [u8; 512], index: usize, value: u16| {
            data[index * 2..index * 2 + 2].copy_from_slice(&value.to_le_bytes());
        };
        set_word(&mut data, 83, 0x4400);
        set_word(&mut data, 100, 0x5678);
        set_word(&mut data, 101, 0x1234);
        set_word(&mut data, 106, 0x5000);
        set_word(&mut data, 117, 2048);
        assert_eq!(
            parse_ata_identify(&data),
            Some(AtaIdentify {
                block_count: 0x1234_5678,
                block_size: 4096,
            })
        );
    }

    #[test]
    fn ata_identify_parser_rejects_missing_lba48_and_bad_sector_sizes() {
        let mut data = [0u8; 512];
        assert_eq!(parse_ata_identify(&data), None);
        data[166] = 0x00;
        data[167] = 0x44;
        data[200..202].copy_from_slice(&1u16.to_le_bytes());
        data[212] = 0x00;
        data[213] = 0x50;
        data[234..236].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(parse_ata_identify(&data), None);
    }

    #[test]
    fn mbr_parser_checks_partition_bounds_and_boot_signature() {
        let mut mbr = [0u8; 512];
        mbr[450] = 0x06;
        mbr[454..458].copy_from_slice(&63u32.to_le_bytes());
        mbr[458..462].copy_from_slice(&1_032_129u32.to_le_bytes());
        mbr[510] = 0x55;
        mbr[511] = 0xaa;
        assert_eq!(
            parse_mbr_partition(&mbr, 1_032_192),
            Some(MbrPartition {
                partition_type: 0x06,
                start_lba: 63,
                sector_count: 1_032_129
            })
        );
        assert_eq!(parse_mbr_partition(&mbr, 1_000_000), None);
        mbr[511] = 0;
        assert_eq!(parse_mbr_partition(&mbr, 1_032_192), None);
    }

    #[test]
    fn fat16_bpb_derives_fixed_root_directory_and_cluster_geometry() {
        let partition = MbrPartition {
            partition_type: 0x06,
            start_lba: 63,
            sector_count: 1_032_129,
        };
        let mut bpb = [0u8; 512];
        bpb[11..13].copy_from_slice(&512u16.to_le_bytes());
        bpb[13] = 16;
        bpb[14..16].copy_from_slice(&1u16.to_le_bytes());
        bpb[16] = 2;
        bpb[17..19].copy_from_slice(&512u16.to_le_bytes());
        bpb[32..36].copy_from_slice(&1_032_129u32.to_le_bytes());
        bpb[22..24].copy_from_slice(&252u16.to_le_bytes());
        bpb[510] = 0x55;
        bpb[511] = 0xaa;
        let volume = parse_fat16_bpb(&bpb, partition, 512).unwrap();
        assert_eq!(
            volume,
            Fat16Volume {
                partition_start: 63,
                total_sectors: 1_032_129,
                bytes_per_sector: 512,
                sectors_per_cluster: 16,
                reserved_sectors: 1,
                fat_count: 2,
                root_entry_count: 512,
                sectors_per_fat: 252,
                root_directory_sectors: 32,
                cluster_count: 64_474,
            }
        );
        assert_eq!(volume.root_directory_lba(), 568);
        assert_eq!(volume.root_directory_sectors(), 32);
        assert_eq!(volume.root_entry_count(), 512);
    }

    #[test]
    fn fat_directory_parser_skips_deleted_lfn_and_volume_entries() {
        let mut entry = [0u8; 32];
        entry[..11].copy_from_slice(b"KERNEL  ELF");
        entry[11] = 0x20;
        entry[26..28].copy_from_slice(&2u16.to_le_bytes());
        entry[28..32].copy_from_slice(&4096u32.to_le_bytes());
        assert_eq!(
            parse_fat_directory_entry(&entry),
            Some(super::FatDirectoryEntry {
                short_name: *b"KERNEL  ELF",
                attributes: 0x20,
                first_cluster: 2,
                file_size: 4096,
            })
        );
        entry[0] = 0xe5;
        assert_eq!(parse_fat_directory_entry(&entry), None);
        entry[0] = b'A';
        entry[11] = 0x0f;
        assert_eq!(parse_fat_directory_entry(&entry), None);
        entry[11] = 0x08;
        assert_eq!(parse_fat_directory_entry(&entry), None);
    }

    #[test]
    fn pci_config_address_checks_register_coordinates() {
        assert_eq!(pci_config_address(2, 3, 1, 0x10), Some(0x8002_1910));
        assert_eq!(pci_config_address(0, 32, 0, 0), None);
        assert_eq!(pci_config_address(0, 0, 8, 0), None);
        assert_eq!(pci_config_address(0, 0, 0, 0x11), None);
    }

    #[test]
    fn pci_header_decoder_extracts_identity_and_bridge_bus() {
        let address = PciAddress {
            bus: 0,
            device: 1,
            function: 0,
        };
        let function =
            decode_pci_function(address, 0x1234_8086, 0x0604_0102, 0x0001_0080, 0x0003_0200)
                .unwrap();
        assert_eq!(function.vendor_id, 0x8086);
        assert_eq!(function.device_id, 0x1234);
        assert_eq!(function.revision, 2);
        assert_eq!(function.class_code, 0x06);
        assert_eq!(function.subclass, 0x04);
        assert_eq!(function.header_type, 1);
        assert_eq!(function.secondary_bus, Some(2));
        assert_eq!(decode_pci_function(address, u32::MAX, 0, 0, 0), None);
    }
}
