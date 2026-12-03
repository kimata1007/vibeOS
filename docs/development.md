# Development

VibeOS is a from-scratch x86-64 OS written in Rust through vibe coding. Apple Silicon macOS runs an emulated x86-64 machine in QEMU.

## Setup and run

Install stable Rust via rustup and QEMU via Homebrew (`brew install qemu`). Then run:

```sh
bash scripts/build.sh
bash scripts/run.sh
```

Set `QEMU_FIRMWARE_DIR` if the firmware is not in Homebrew's default directory. The build compiles a minimal static user ELF and stages it at `build/esp/USER/INIT.ELF`; the scripts stage a FAT boot volume under build/esp without writing physical disks.

## Boot sequence

UEFI loads BOOTX64.EFI, prints a boot message, and exposes the memory map. The loader embeds a separately linked ELF kernel, copies its loadable segments at 32 MiB, captures GOP information, obtains the final memory map, and exits Boot Services. The kernel switches to its own stack, writes to COM1, and draws directly to the RGB/BGR framebuffer.

Expected terminal: VibeOS kernel entered after ExitBootServices; Framebuffer rendered.
Expected QEMU display: VIBEOS / KERNEL OK.

These are baseline boot outputs; feature-specific QEMU verification results are recorded below. Current implementation still assumes a free fixed kernel load address, identity-mapped boot ranges below 4 GiB, and a supported GOP mode. Paging is writable/executable and does not isolate processes. The loader's memory, BootInfo, and framebuffer remain reserved. License is pending a project decision.

## Desktop OS roadmap

The current baseline is the merged framebuffer handoff (PR #7). There are no open pull requests or issues at the time this plan was prepared. The latest `main` CI run for commit `0bb1508` succeeded. This plan is ordered by implementation dependencies; each numbered item is intended to be a reviewable PR, and dependent PRs may target the preceding feature branch while it is under review.

| Order | Feature / proposed PR | Depends on | State |
| --- | --- | --- | --- |
| 08 | Kernel logging and panic diagnostics | Current kernel handoff | PR #19 open; CI passed |
| 09 | GDT and TSS | Kernel entry, logging (PR #19) | PR #20 open; CI passed |
| 10 | IDT and CPU exception handlers | GDT/TSS (PR #20), logging | PR #21 open; CI passed |
| 11 | Parse and reserve UEFI memory map; physical page allocator | BootInfo, exception diagnostics (PR #21) | PR #22 open; CI passed |
| 12 | Kernel virtual memory and owned page tables | Physical allocator (PR #22); preserve live boot ranges | PR #23 open; CI passed |
| 13 | Kernel heap allocator | Physical memory (PR #22), virtual memory (PR #23) | PR #24 open; CI passed |
| 14 | Interrupt controller and IRQ dispatch | IDT (PR #21), GDT/TSS (PR #20) | PR #25 open; CI passed |
| 15 | Timer and clock ticks | IRQ dispatch | In progress; PR #26 |
| 16a | PS/2 keyboard driver and scan-code input queue | IRQ dispatch (PR #25), controller I/O | PR #27 open; CI passed |
| 16b | PS/2 mouse driver and packet input | Keyboard/i8042 setup (PR #27), IRQ dispatch (PR #25) | PR #28 open; CI passed |
| 17 | PCI enumeration and device model | Physical/virtual memory; configuration mechanism access | PR #29 open; CI passed |
| 18 | Framebuffer drawing primitives and bitmap font | Existing GOP framebuffer | PR #30 open; CI passed |
| 19a | Block-device geometry, I/O contract, and registry | Existing kernel memory and heap | PR #31 open; CI passed |
| 19b | QEMU AHCI storage driver | PCI BAR mapping, DMA-safe memory | PR #32 open; CI passed |
| 20a | MBR partition parsing, FAT16 read-only mount, root directory listing | Block-device API and AHCI driver | PR #33 open; CI passed |
| 20b | FAT16 directory traversal and file reads | FAT16 mount (PR #33), AHCI block reads | PR #34 open; CI passed |
| 20c | FAT16 new-file creation and writes in existing directories | FAT16 file reads (PR #34), AHCI block writes | PR #38 open; CI passed |
| 20d | FAT16 directory creation and dot entries | FAT16 file writes (PR #38) | PR #39 open; CI passed |
| 20e | FAT16 regular-file deletion and cluster reclamation | FAT16 directory creation (PR #39) | PR #40 open; CI passed |
| 20f | FAT16 same-directory regular-file rename | FAT16 directory entry lookup (PR #39) | PR #41 open; CI passed |
| 20g | FAT16 subdirectory cluster-chain growth | FAT16 directory creation and block writes | PR #42 open; CI passed |
| 20h | FAT16 empty-directory removal and cluster reclamation | FAT16 directory chains and file deletion | PR #43 open; CI passed |
| 21a | 4 KiB user-page mappings while keeping neighboring kernel pages supervisor-only | Physical memory and kernel page tables | PR #44 open; CI passed |
| 21b | Ring-3 transition, kernel interrupt stack, and syscall gate | GDT/TSS, IDT, user-page mapping (PR #44) | PR #45 open; CI passed |
| 21c | ELF64 user image validation | User mode and bounded ELF parsing | PR #46 open; CI passed |
| 21d | ELF64 PT_LOAD image mapping and BSS initialization | ELF validation (PR #46), user-page mapping | PR #47 open; CI passed |
| 21e | FAT16 user program loading and execution | ELF loading (PR #47), FAT16 file reads, ring-3 exit syscall | PR #48 open; CI passed |
| 22 | Task state and cooperative context switching | GDT/TSS, IDT, kernel stacks | PR #49 open; CI passed |
| 23 | Timer-driven scheduler | Tasks, timer, interrupt-safe switching | PR #50 open; CI passed |
| 24a | Initial syscall ABI (exit and console write) | User mode, user-page validation, COM1 | PR #51 open; CI passed |
| 24b | Process lifecycle and per-process address spaces | Task scheduler, syscall ABI | Planned |
| 25 | User applications and terminal I/O | Syscalls, filesystem, input events | Planned |
| 26 | Input event queue and pointer cursor | Keyboard/mouse, framebuffer primitives | Planned |
| 27 | Window manager, widgets, desktop shell | User apps, graphics, input events | Planned |
| 28 | File manager and text editor | Desktop shell, filesystem | Planned |
| 29 | Network device driver and Ethernet | PCI, DMA-safe memory | Planned |
| 30 | ARP, IPv4, ICMP, UDP | Ethernet | Planned |
| 31 | TCP, DHCP, DNS | IPv4, UDP/TCP | Planned |
| 32 | Socket API and user application networking | Syscalls, TCP/UDP, process lifecycle | Planned |

### Dependency notes

- Establish logging and panic diagnostics before exception handling so fatal CPU state can be reported. Keep early logging usable without heap allocation, interrupts, or locks.
- Install GDT/TSS before IDT handlers that may use a dedicated exception stack. Parse the UEFI memory map while its descriptor format and reserved loader allocations are still available. Never reclaim the loader, kernel, active stack, BootInfo/map, or framebuffer ranges.
- Build new page tables only after physical page allocation is reliable; explicitly map all live boot handoff regions before switching CR3. Add the heap after the kernel has a safe virtual mapping strategy.
- Keep interrupt-controller setup separate from device drivers. Enable individual IRQ sources only after handlers and end-of-interrupt behavior are in place. Use the QEMU q35 machine's discoverable interrupt topology rather than assuming legacy PIC routing forever.
- Bring up the PS/2 keyboard and mouse in separate reviewable changes. Keep device command polling out of interrupt context; IRQ handlers should only drain device bytes into bounded queues. Start with legacy set-1 keyboard decoding before building the general input event queue.
- Add process isolation only after page-table ownership and user-mode entry are validated. User applications depend on a stable syscall and file descriptor interface.
- Bring up graphics primitives independently of windowing. The desktop depends on working keyboard/mouse events and a cooperative or preemptive task model.
- Network protocols depend on a functioning PCI device path and packet buffers. User sockets are last because they depend on both the network stack and process/syscall interfaces.
- Keep the block API independent of its transport. Establish logical block geometry, bounds checks, and a minimal registry before adding AHCI command lists and DMA structures; mount filesystems only over a QEMU-verified storage driver.
- The AHCI bring-up is polled and single-core: use PCI BAR5, below-4-GiB identity-mapped DMA, and a single command slot with a 4 KiB bounce buffer. It intentionally supports one attached SATA disk and LBA48 ATA commands; interrupt-driven completion, hot-plug, ATAPI, NCQ, and 64-bit DMA are later work.
- Start the filesystem with MBR partition bounds and FAT16 metadata validation. FAT16's fixed root directory can be enumerated without following cluster chains; file data, subdirectories, long filenames, and mutations remain separate work.
- Follow FAT16 cluster chains with a volume-derived step limit and validate the chain before copying file bytes. Test writes against a host-side block device or an explicitly disposable image; do not modify the UEFI staging volume during boot tests.
- Keep static ELF loading bounded: validate the complete program-header plan before allocating pages, cap the number of mapped pages, zero every page before copying segment bytes, and reserve the initial stack outside the load range. The current one-shot loader maps into the shared kernel page tables and is not process isolation; separate address-space ownership follows later.
- Create a directory by allocating and zeroing one cluster, writing `.` and `..` entries, linking its FAT entry, and publishing the parent entry last. Directory growth and deletion remain separate operations.

### Validation policy

For each PR, run formatting, target builds, Clippy, relevant host-side unit tests where code can be separated from privileged instructions, and QEMU/OVMF boot checks when the local toolchain and firmware are available. Record exact commands and observed results in the PR. CI currently checks formatting, shell syntax, both target builds, kernel ELF shape, and Clippy; extend it when pure parsing or protocol logic gains host-testable modules. Expected output is not evidence of a QEMU run. Do not mark hardware paths verified when only compilation passed.

### Progress tracking

Update the state table and dependency notes as PRs are opened, reviewed, changed, or merged. Keep implementation-specific boot assumptions and limitations alongside the feature that introduces them.

PR #19 validation on the Apple Silicon development host: rustup-managed Rust 1.100.1 passed `cargo fmt --all -- --check`, both target builds via `bash scripts/build.sh`, and Clippy for the kernel and bootloader with `-D warnings`. QEMU 11.1.3 with OVMF, q35/TCG booted the kernel and printed the INFO messages over COM1; QEMU was intentionally stopped after 12 seconds because the kernel remains in its idle halt loop. The panic output path was compiled but not triggered during this boot check. PR #19 CI passed on commit `c9a3468`.

PR #20 validation on the same host: formatting, both target builds, and kernel Clippy passed. QEMU 11.1.3 with OVMF, q35/TCG booted after the GDT and TSS were loaded, then printed the subsequent kernel and framebuffer INFO logs. QEMU was stopped after 12 seconds in the existing idle loop. TSS stack switching is not yet exercised because user mode and interrupt privilege transitions are not implemented. PR #20 CI passed.

PR #21 adds 32 exception stubs, normalized error-code frames, fatal COM1 diagnostics, and a dedicated IST1 stack for double faults. The normal QEMU boot passed. A temporary, uncommitted `UD2` instruction verified that vector 6 was reported with error code 0 and the faulting RIP, then the temporary instruction was removed. QEMU was stopped after the panic handler reached its expected halt loop. PR #21 CI passed on commit `d1a578c`.

PR #22 introduces a bounded early frame allocator for UEFI conventional memory below 4 GiB. Loader, kernel, framebuffer, all non-conventional ranges, and the first MiB stay reserved. Its 1 MiB frame-state table can be host-tested independently. Current identity mapping and single-core serialization are explicit constraints until virtual memory and interrupt-safe locking are implemented. On QEMU 256 MiB, 52,395 frames were available; the boot smoke check allocated frame 0x100000 and released it, restoring the same free count.

PR #23 replaces firmware page tables with a kernel-owned PML4, PDPT, and four page directories. It maps the low 4 GiB with 2 MiB writable identity pages and reserves six frames for those tables. The QEMU boot reached the framebuffer render after CR3 changed and logged the active PML4 at 0x100000. CI passed on commit `516f3cf`. This is an early mapping, not isolation: memory is writable/executable and only addresses below 4 GiB are covered.

PR #24 adds a first-fit, coalescing free-list heap with a global spin lock. It uses a 1 MiB contiguous physical arena, enables Rust's `GlobalAlloc`, and smoke-tests `Vec`/`Box` allocation and deallocation after paging is active. Host tests cover alignment, reuse, coalescing, oversized requests, and one-time initialization.

PR #25 adds the legacy dual 8259A PIC used by QEMU q35 compatibility routing. It remaps IRQ0–15 to IDT vectors 32–47, leaves all lines masked until a handler is registered, sends EOIs after dispatch, and handles spurious IRQ7/15. QEMU verified the software INT stub/dispatcher/IRET path. CI passed on `6bcb298`.

PR #26 programs PIT channel 0 in periodic mode 3 and delivers ticks through the registered PIC IRQ0 handler. The handler only increments an atomic counter; boot enables CPU interrupts after the PIT and handler are configured, then waits for ten real timer interrupts. The legacy PIT input clock is approximately 1.193182 MHz; the selected divisor requests 100 Hz. This remains a single-core clock tick source: it does not provide monotonic wall-clock time, timer queues, calibration, APIC routing, or interrupt-safe general-purpose locks.

PR #26 local validation on Apple Silicon: `cargo fmt --all -- --check`, `cargo test -p vibeos-kernel --lib` (12 passed), `bash scripts/build.sh`, and Clippy for the UEFI bootloader and x86-64 kernel with `-D warnings` passed using the rustup-managed toolchain. QEMU 11.1.3 with OVMF, q35/TCG booted and printed `PIT hardware IRQ0 verified: 10 ticks`, then reached framebuffer rendering. The timer callback was kept allocation-free. GitHub Actions CI passed on implementation commit `ac3f886`; each later PR revision is rechecked.

PR #27 initializes the first i8042 port, enables set-2-to-set-1 translation, requests keyboard scan-code reporting, registers IRQ1, and buffers incoming bytes in a bounded single-producer/single-consumer ring. The host-testable decoder recognizes common set-1 keys, extended prefixes, press/release state, shift, caps lock, and the complete Pause sequence. The idle kernel loop drains queued scan codes to COM1 for bring-up verification. QEMU monitor `sendkey a` produced make code `0x1e` and break code `0x9e` on serial. The queue is intentionally raw scan codes; GUI key events and layout handling come later. CI run #32 passed on implementation commit `9fa2246`; each later PR revision is rechecked.

PR #28 initializes the i8042 auxiliary port, sends mouse defaults and data-reporting commands, registers PIC IRQ12, and drains auxiliary bytes into a bounded queue. A host-testable three-byte decoder validates packet sync, buttons, signed movement deltas, and overflow. QEMU monitor `mouse_move 10 20` produced `dx=10 dy=-20`; `mouse_button 1` / `mouse_button 0` produced left-button press/release packets. Coordinates are raw relative deltas (PS/2 positive Y points upward); cursor tracking and pointer events will be added with the graphics/input work. CI run #34 passed on implementation commit `dd2c2e9`; each later PR revision is rechecked.

PR #29 accesses PCI configuration mechanism #1 through ports 0xCF8/0xCFC, checks vendor IDs, handles multifunction devices, and follows configured secondary bus numbers behind PCI-to-PCI bridges. It logs address, vendor/device IDs, class, revision, and header type during early single-core boot. Pure configuration-address bounds and header decoding are host-tested. QEMU q35/TCG reported five functions, including the host bridge, VGA adapter, and SATA controller. This is enumeration only; it does not assign resources, enable bus mastering, perform DMA, or attach drivers. CI run #36 passed on implementation commit `61b559a`; each later PR revision is rechecked.

PR #30 factors raster operations into a host-testable Canvas over packed RGB/BGR pixels, adding clipped pixel/rectangle/line drawing and scaled 8x8 basic-Latin text. The QEMU splash screen uses these primitives to demonstrate a small desktop-themed panel. The embedded glyph table is a public-domain asset from dhepper/font8x8; no font library is linked. Local fmt, 23 host tests, both target builds, and both Clippy checks passed. QEMU 11.1.3 with OVMF/q35/TCG booted and a 1280×800 monitor screenshot showed the rendered text and shapes. This remains direct rendering without double buffering, alpha blending, or Unicode shaping. GitHub Actions run #38 passed on implementation commit `a2faa65`; each later PR revision is rechecked.

PR #31 defines a variable logical-block geometry (supporting both 512-byte and 4 KiB devices), validates contiguous transfers and overflow-safe ranges, and adds a borrowed fixed-capacity registry with exclusive mutable access. Local fmt, 26 host tests, both target builds, and both Clippy checks passed. QEMU q35/TCG regression boot reached PCI enumeration and framebuffer rendering; no storage I/O is exercised by this interface-only change. Host tests cover multi-block reads/writes, read-only devices, invalid geometry, alignment, range overflow, missing IDs, and registry capacity. A concrete QEMU storage transport is the next PR; this interface alone does not claim persistent storage is available. GitHub Actions run #40 passed on implementation commit `a878a4b`; each later PR revision is rechecked.

PR #32 adds a polled AHCI driver for the first attached SATA disk. It enables PCI memory decoding and bus mastering with a 16-bit PCI Command write, validates BAR5, stops and restarts the selected port's command engine, and issues IDENTIFY DEVICE plus one-sector READ DMA EXT / WRITE DMA EXT commands. The command list, received-FIS area, command table, and a 4 KiB data bounce buffer use four contiguous pages below 4 GiB. ATA IDENTIFY parsing validates LBA48 and reads capacity and optional logical-sector size; host tests cover 512/4096-byte geometry and invalid reports. Local formatting, 28 host tests, both target builds, and both Clippy checks passed. QEMU 11.1.3 with OVMF/q35/TCG detected the ICH9 SATA controller, reported 1,032,192 blocks of 512 bytes, read LBA0 through DMA, and verified its `0x55AA` boot signature. The driver currently has one command slot, one disk, polling, no interrupts/hot-plug/ATAPI/NCQ, and a 4096-byte maximum logical block. QEMU's firmware staging volume was read only; sector writes are implemented but not exercised against a disposable disk in this check. AHCI register and DMA layouts follow the [Intel AHCI 1.3.1 specification](https://www.intel.com/content/dam/www/public/us/en/documents/technical-specifications/serial-ata-ahci-spec-rev1-3-1.pdf). GitHub Actions run #42 passed on implementation commit `090da8e`; later PR revisions are rechecked.

PR #33 parses the first in-range primary MBR partition, validates FAT16 BPB geometry and the fixed root-directory region, and lists live 8.3 entries while skipping deleted, long-name, and volume-label entries. It deliberately does not follow file or subdirectory cluster chains yet. Host tests cover MBR bounds/signature checks, FAT16 root/data layout, and directory-entry filtering. Local formatting, 31 host tests, both target builds, and both Clippy checks passed. QEMU 11.1.3 with OVMF/q35/TCG mounted the staging FAT16 partition at LBA 63, validated its 512-byte sector geometry and 64,474 clusters, then listed the root `EFI` directory. Microsoft FAT data layout and cluster-count type classification follow the [Microsoft FAT Specification](https://www.scs.stanford.edu/~zyedidia/docs/_other/fat.pdf). GitHub Actions run #44 passed on commit `6fc27f9`; later PR revisions are rechecked.

PR #34 adds a read-only FAT16 filesystem view that resolves uppercase 8.3 paths through root and subdirectories, follows FAT cluster chains, and reads file bytes into a caller-provided buffer. It bounds traversal by the validated volume cluster count, detects cycles before copying the requested file, and rejects short buffers, invalid chains, directories used as files, and missing paths. Host tests use a sparse in-memory FAT16 disk to cover a nested file spanning two clusters, missing paths, short buffers, and looped chains. Local formatting, 33 host tests, both target builds, and both Clippy checks passed. QEMU 11.1.3 with OVMF/q35/TCG read `EFI/BOOT/BOOTX64.EFI` through AHCI; it returned 108,032 bytes beginning with the `MZ` executable signature. This remains read-only and requires preallocated caller storage; long filenames and FAT12/FAT32 are unsupported. GitHub Actions run #46 passed on implementation commit `b954a4b`; later PR revisions are rechecked.

PR #38 adds FAT16 file creation in an existing directory using uppercase 8.3 names. It reserves free clusters, zero-fills cluster tails, writes the data and mirrored FAT entries, then publishes a directory entry. Host tests cover a 600-byte multi-cluster create/read round trip, empty files, and duplicate-name rejection. Local formatting, 34 host tests, both target builds, and both Clippy checks passed. QEMU boot/read regression read the 112,128-byte UEFI loader successfully; no write was issued to the firmware staging volume. The write path is tested with a sparse in-memory BlockDevice, not a disposable QEMU disk yet. Interrupted device writes may leave allocated but unreachable clusters or mismatched FAT copies; directory extension, delete, rename, and rollback/recovery are not implemented. GitHub Actions run #50 passed on implementation commit `52cd06c`; later PR revisions are rechecked.

PR #39 creates FAT16 directories inside existing root/subdirectories. It allocates a cluster, writes the `.`/`..` entries (using parent cluster zero for the root), mirrors the EOC FAT entry, and then publishes the directory entry in its parent. Host tests create a directory, reject a duplicate, create a file inside it, and read the nested path back. Local formatting, 35 host tests, both target builds, and both Clippy checks passed. QEMU OVMF/q35/TCG regression boot still mounts FAT16 and reads the 112,128-byte UEFI loader; no write was issued to the staging volume. Existing directories cannot grow beyond their current cluster chain. GitHub Actions run #52 passed on implementation commit `66c3793`; later PR revisions are rechecked.

PR #40 adds regular-file deletion by 8.3 path. It validates the full bounded cluster chain, marks the directory entry deleted, then frees each cluster in every FAT copy. If an I/O error occurs after unlinking, storage can leak but a live directory entry will not point to released clusters. Host tests cover multi-cluster reclamation and reuse, empty-file deletion, missing paths, and directory rejection. QEMU regression covers boot and FAT16 reads only; no volume writes are issued from QEMU. GitHub Actions run #54 passed on commit `64f9683`.

PR #41 renames regular files in place within the same directory by replacing the 11-byte 8.3 name field in the existing directory entry. This keeps the cluster chain and file contents unchanged and requires one sector write. It rejects directories, collisions, and cross-directory moves. Host tests cover same-name no-op, content preservation, collision rejection, and unsupported moves. All 39 host tests, both target builds, and both Clippy checks passed. QEMU OVMF/q35/TCG boot regression mounted FAT16 and read the 113,664-byte EFI loader; no volume writes were issued. GitHub Actions run #55 passed on commit `6a7fc14`.

PR #42 extends a full subdirectory by allocating and zeroing a free cluster, marking it as end-of-chain in every FAT copy, and linking the prior tail to it. The fixed-size FAT16 root directory remains unchanged. Host coverage fills a directory cluster, adds an overflow entry, and reads it through the extended chain. GitHub Actions run #56 passed on implementation commit `f07ad4b` and run #57 passed on documentation commit `8dc38e0`.

PR #43 removes empty FAT16 subdirectories. It checks all active entries across the bounded cluster chain, permits only `.` and `..`, then unlinks the parent entry and releases the chain in every FAT copy. Nonempty directories are rejected. All 42 host tests pass, including multi-cluster directory removal and reclamation. Both target builds, both Clippy checks, rustfmt, and QEMU OVMF/q35/TCG boot regression passed; QEMU mounted FAT16 and read the 113,664-byte EFI loader without issuing volume writes. GitHub Actions runs #58 through #60 passed across implementation and documentation commits.

PR #44 adds a 4 KiB user-page mapping operation for the current low 4 GiB identity map. It splits only the affected 2 MiB PDE into supervisor-only 4 KiB leaves, then marks the requested leaf and its upper-level path user-accessible. All 43 host tests, both target builds, both Clippy checks, and rustfmt passed. QEMU smoke logs confirm an allocated frame maps at a reserved test VA and writes through that alias are visible through the physical frame; FAT16 boot/read regression also passed. Host tests cover large-page splitting and supervisor-only sibling leaves. GitHub Actions run #62 passed on implementation commit `ef41189`; later PR revisions are rechecked.

PR #45 adds an actual ring-3 transition and one-shot exit syscall. It installs a DPL-3 int 0x80 gate, switches privilege transitions to a dedicated TSS RSP0 stack, clears general registers before IRETQ, and returns from the exit syscall to the saved ring-0 call site while restoring flags and registers. All 43 host tests, both target builds, both Clippy checks, and rustfmt passed. QEMU boot logs confirm a tiny machine-code image entered ring 3 and exited through syscall 0 before continuing kernel execution. GitHub Actions runs #64 and #65 passed on implementation and documentation commits.

PR #46 adds host-testable validation for static ELF64 x86-64 user images. It checks the ELF header, program-header table, bounded non-overlapping PT_LOAD regions, file ranges, permissions, alignment, and executable entry point. Dynamic linking, interpreters, and TLS are rejected. All 47 host tests, both target builds, both Clippy checks, and rustfmt passed. QEMU boot, ring-3 exit, AHCI/FAT16 mount, and EFI file-read regression passed. The parser returns a fixed-capacity load plan and does not yet map segments or execute an ELF. GitHub Actions run #66 passed on parser implementation commit `5c7c122`; later PR revisions are rechecked.

PR #47 extends the restricted ELF path to materialize PT_LOAD pages, copy file-backed bytes, zero BSS and padding, map permissions, create an initial user stack, and reclaim mapped frames after the one-shot exit syscall. The parser caps an image at 256 load pages and reserves a separate stack page. Fifty-one host tests, target builds, both Clippy checks, formatting, and `git diff --check` passed locally. QEMU 11.1.3 with OVMF/q35/TCG ran a synthetic static ELF through ring 3 and observed syscall exit; the AHCI/FAT16 boot regression also passed. The loader still uses an in-memory test ELF; reading an application from FAT16 and the general process/address-space lifecycle remain future work. GitHub Actions run #68 passed on implementation commit `db79101`; the documentation update is rechecked separately.

PR #48 builds a small static x86-64 user ELF and places it at `USER/INIT.ELF` in the QEMU FAT volume. The kernel reads that path through the AHCI-backed FAT16 implementation and passes the file bytes to the bounded ELF loader from PR #47. Local build and user-app Clippy passed; 51 host tests passed. QEMU 11.1.3 with OVMF/q35/TCG read the 4,632-byte file and logged `FAT16 user ELF entered ring 3 and exited`; the existing AHCI, EFI file-read, PIT, ring-3, and framebuffer checks also passed. GitHub Actions runs #70 (implementation commit `7d19591`) and #71 (documentation commit `a6c9d8f`) passed. The sample app only invokes the exit syscall; user application I/O, process isolation, and general lifecycle management remain future work.

PR #49 adds a fixed-capacity task state table with round-robin ready selection, blocking, waking, and exit transitions. The x86-64 assembly context switch saves/restores SysV callee-saved registers and RSP. A QEMU smoke test creates two static kernel stacks, alternates between them, resumes both saved contexts, and verifies both tasks exit. Fifty-four host tests, kernel build and Clippy passed locally; QEMU 11.1.3 with OVMF/q35/TCG logged `Cooperative task context switching verified`, alongside the FAT16 user ELF and existing boot checks. GitHub Actions runs #72 (implementation commit `1b7218c`), #73 (progress-record commit `8406469`), and #74 (CI-result record `5540e7d`) passed. This is cooperative single-core switching with fixed smoke-test tasks while interrupts are disabled; timer preemption, dynamic task creation, per-task resource reclamation, and user-process scheduling remain later work.

PR #50 adds an IRQ post-EOI callback path and uses PIT ticks to preempt two busy kernel tasks. The callback acknowledges the 8259A before switching RSP, preventing the in-service IRQ from blocking later timer deliveries. Two task counters advanced under QEMU q35/TCG; at the target tick the scheduler resumed the boot context and the kernel logged `PIT preemptive task scheduler verified`. Fifty-five host tests, all builds, Clippy, formatting, and shell syntax checks passed locally. GitHub Actions runs #75 (implementation commit `224f6a6`) and #76 (documentation commit `ad914f5`) passed. The scheduler is still a fixed two-task single-core smoke path; it does not yet schedule user processes, handle SMP, or reclaim task stacks.

PR #51 defines an initial x86-64 syscall ABI: RAX=0 exits the one-shot user program; RAX=1 writes the buffer at RDI with length RSI to COM1, capped at 4 KiB. Before copying, the kernel checks overflow-safe user bounds and verifies every touched page has present user-accessible page-table entries. The sample FAT16 user ELF prints `Hello from VibeOS!` then exits. Fifty-eight host tests, builds, Clippy, and formatting passed locally. QEMU 11.1.3 with OVMF/q35/TCG showed the console string from ring 3 and returned through exit; FAT16, cooperative and timer task switching, and framebuffer regressions passed. GitHub Actions run #77 passed on implementation commit `bd0797a`; the documentation update is rechecked separately. File descriptors, general read/write, process-specific page tables, and isolation remain future work.
