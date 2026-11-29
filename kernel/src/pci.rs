//! PCI configuration-space enumeration through legacy mechanism #1.
use crate::logger;

const CONFIG_ADDRESS: u16 = 0xcf8;
const CONFIG_DATA: u16 = 0xcfc;

/// Enumerate functions on bus 0 and every secondary bus behind PCI bridges.
///
/// # Safety
/// The caller must serialize access to ports 0xCF8/0xCFC. This early single-core
/// boot scan runs before device drivers use PCI configuration space.
pub unsafe fn enumerate_and_log() -> usize {
    let mut pending = [false; 256];
    let mut visited = [false; 256];
    pending[0] = true;
    let mut count = 0;

    for bus_index in 0..256 {
        if !pending[bus_index] || visited[bus_index] {
            continue;
        }
        visited[bus_index] = true;
        let bus = bus_index as u8;

        for device in 0..32u8 {
            // SAFETY: bus/device/function/register are bounded by the PCI spec.
            let id = unsafe { read_config(bus, device, 0, 0x00) };
            if id as u16 == u16::MAX {
                continue;
            }
            // SAFETY: the present function's standard header register is readable.
            let header = unsafe { read_config(bus, device, 0, 0x0c) };
            let function_count = if ((header >> 16) as u8) & 0x80 != 0 {
                8
            } else {
                1
            };

            for function in 0..function_count {
                let function = function as u8;
                let id = if function == 0 {
                    id
                } else {
                    // SAFETY: function is below eight and was enabled by the multifunction bit.
                    unsafe { read_config(bus, device, function, 0x00) }
                };
                if id as u16 == u16::MAX {
                    continue;
                }
                // SAFETY: standard type-0/type-1 header dwords are in range.
                let class_revision = unsafe { read_config(bus, device, function, 0x08) };
                let header_types = unsafe { read_config(bus, device, function, 0x0c) };
                let class_code = (class_revision >> 24) as u8;
                let subclass = (class_revision >> 16) as u8;
                let bridge_buses = if class_code == 0x06 && subclass == 0x04 {
                    // SAFETY: PCI-to-PCI bridge bus numbers are at offset 0x18.
                    unsafe { read_config(bus, device, function, 0x18) }
                } else {
                    0
                };
                let Some(entry) = vibeos_kernel::decode_pci_function(
                    vibeos_kernel::PciAddress {
                        bus,
                        device,
                        function,
                    },
                    id,
                    class_revision,
                    header_types,
                    bridge_buses,
                ) else {
                    continue;
                };
                count += 1;
                logger::info(format_args!(
                    "PCI {:02x}:{:02x}.{} {:04x}:{:04x} class={:02x}:{:02x}:{:02x} rev={:02x} header={:02x}",
                    entry.address.bus,
                    entry.address.device,
                    entry.address.function,
                    entry.vendor_id,
                    entry.device_id,
                    entry.class_code,
                    entry.subclass,
                    entry.programming_interface,
                    entry.revision,
                    entry.header_type
                ));
                if let Some(secondary) = entry.secondary_bus
                    && !visited[secondary as usize]
                {
                    pending[secondary as usize] = true;
                }
            }
        }
    }
    count
}

unsafe fn read_config(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    let Some(address) = vibeos_kernel::pci_config_address(bus, device, function, offset) else {
        return u32::MAX;
    };
    // SAFETY: caller serializes mechanism #1 access and address was validated above.
    unsafe {
        out_dword(CONFIG_ADDRESS, address);
        in_dword(CONFIG_DATA)
    }
}

unsafe fn out_dword(port: u16, value: u32) {
    // SAFETY: the caller owns the PCI mechanism #1 address port.
    unsafe {
        core::arch::asm!(
            "out dx, eax",
            in("dx") port,
            in("eax") value,
            options(nomem, nostack, preserves_flags)
        );
    }
}

unsafe fn in_dword(port: u16) -> u32 {
    let value: u32;
    // SAFETY: the caller owns the PCI mechanism #1 data port.
    unsafe {
        core::arch::asm!(
            "in eax, dx",
            in("dx") port,
            out("eax") value,
            options(nomem, nostack, preserves_flags)
        );
    }
    value
}
