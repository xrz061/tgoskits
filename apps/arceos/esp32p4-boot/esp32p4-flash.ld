ENTRY(_start)

MEMORY {
    /*
     * ESP32-P4 Flash XIP memory map:
     *   - Exactly TWO Flash-mapped segments (rom_index < 2 in ESP-IDF bootloader):
     *       1) DROM at 0x4000_0020 (starts with 256B ESP_APP_DESC; max align <= 16)
     *       2) IROM at 0x4010_0020 (.text)
     *   - HP L2MEM [0x4FF0_0000, 0x4FF8_0000) is 512 KB (below the 256 KB L2 Cache).
     *   - .percpu.template (389 B, align 64) lives in RAM so DROM stays 0x20-aligned.
     */
    DROM (r)   : ORIGIN = 0x40000020, LENGTH = 1M - 0x20
    IROM (rx)  : ORIGIN = 0x40100020, LENGTH = 6M - 0x20
    RAM  (rwx) : ORIGIN = 0x4FF00000, LENGTH = 512K
}

SECTIONS {
    .rodata : ALIGN(4) {
        KEEP(*(.rodata_desc))
        . = ALIGN(4);

        _srodata = .;
        *(.rodata .rodata.*)
        *(.srodata .srodata.*)
        . = ALIGN(4);
        _erodata = .;

        __init_array_start = .;
        KEEP(*(.init_array .init_array.*))
        __init_array_end = .;

        __sdriver_register = .;
        KEEP(*(.driver.register*))
        __edriver_register = .;

        . = ALIGN(4);
        _ex_table_start = .;
        KEEP(*(__ex_table))
        _ex_table_end = .;

        . = ALIGN(4);
        _nofault_ex_table_start = .;
        KEEP(*(__nofault_ex_table))
        _nofault_ex_table_end = .;

        . = ALIGN(4);
        __axtest_array = .;
        KEEP(*(SORT(.axtest_array)))
        __axtest_array_end = .;

        . = ALIGN(4);
        __axtest_mod_hooks_start = .;
        KEEP(*(SORT(.axtest_mod_hooks)))
        __axtest_mod_hooks_end = .;

        . = ALIGN(4);
        KEEP(*(scope_local))

        . = ALIGN(8);
        __PERCPU_INIT_START = .;
        KEEP(*(.percpu.init))
        __PERCPU_INIT_END = .;

        . = ALIGN(8);
        __PERCPU_ALIGN_START = .;
        KEEP(*(.percpu.align))
        __PERCPU_ALIGN_END = .;
        __PERCPU_TEMPLATE_ALIGN_START = .;
        __PERCPU_TEMPLATE_ALIGN_END = . + 64;
        . = ALIGN(4);
    } > DROM

    .iram.text : ALIGN(4) {
        _stext_ram = .;
        KEEP(*(.text.init))
        . = ALIGN(64);
        KEEP(*(.text.trap))
        *(.text.entry)
        *(.text.*axplat_esp32p4*)
        . = ALIGN(4);
        _etext_ram = .;
    } > RAM

    .text : ALIGN(4) {
        _stext = .;
        *(.text .text.*)
        . = ALIGN(4);
        _etext = .;
    } > IROM

    _skernel = ORIGIN(IROM);

    .data : ALIGN(64) {
        _sdata = .;
        KEEP(*(.percpu.template.header))
        *(SORT_BY_NAME(.percpu.template.storage*))
        KEEP(*(.percpu.template.end))
        . = ALIGN(8);
        PROVIDE(__global_pointer$ = . + 0x800);
        *(.sdata .sdata.*)
        *(.data .data.*)
        . = ALIGN(4);
        _edata = .;
    } > RAM

    .bss (NOLOAD) : ALIGN(8) {
        _sbss = .;
        *(.sbss .sbss.*)
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(8);
        _ebss = .;
    } > RAM

    .dma_noload (NOLOAD) : ALIGN(64) {
        *(.dma_noload .dma_noload.*)
        . = ALIGN(64);
    } > RAM

    .percpu.runtime (NOLOAD) : ALIGN(64) {
        __cpu0_percpu_area = .;
        . += ALIGN(64 + __PERCPU_TEMPLATE_END_SIZE, 64);
        . = ALIGN(64);
    } > RAM

    .stack (NOLOAD) : ALIGN(16) {
        boot_stack = .;
        . += 32K;
        . = ALIGN(16);
        boot_stack_top = .;
    } > RAM

    . = ALIGN(4096);
    _ekernel = .;
    __heap_start = _ekernel;
    __heap_end = 0x4FF80000;

    /DISCARD/ : {
        *(.eh_frame*)
        *(.note*)
        *(.comment)
    }
}

__PERCPU_TEMPLATE_END_SIZE = DEFINED(__CPU_LOCAL_TEMPLATE_END) && DEFINED(__CPU_LOCAL_AREA_PREFIX) ? (__CPU_LOCAL_TEMPLATE_END + 1 - __CPU_LOCAL_AREA_PREFIX) : 256;

ASSERT(!DEFINED(__CPU_LOCAL_TEMPLATE_END) ||
       !DEFINED(__CPU_LOCAL_AREA_PREFIX) ||
       __CPU_LOCAL_TEMPLATE_END >= __CPU_LOCAL_AREA_PREFIX,
       "CPU area end sentinel must follow prefix")
