//! Bare-metal MIPI-DSI + EK79007 + DW-GDMA display driver for ESP32-P4-Function-EV-Board.
//!
//! Register addresses, timing values, LDO VO3 mapping (`unit_id = 1` -> `0x5011_51c0/c4`),
//! EK79007 DCS init sequence, DSI Bridge config, and DW-GDMA LLI layout match the board's
//! factory ESP-IDF firmware (`esp32_p4_function_ev_board` + `ek79007`).
//!
//! To avoid requiring external PSRAM, the framebuffer uses a compact `1024 x 60` RGB565
//! buffer (120 KB in internal HP L2MEM) scanned out at full `1024 x 600 @ 60 Hz` via a
//! 600-entry cyclic DW-GDMA linked list (10x vertical line repeat). With `4x` horizontal font
//! scaling, every 8x8 glyph renders as a bold `32 x 80` character.
//!
//! CPU writes to both the framebuffer and the LLI ring go through the ESP32-P4 HP L2MEM
//! non-cacheable alias (`+ 0x4000_0000`, i.e. `0x8ffx_xxxx`) while DW-GDMA reads their
//! physical `0x4ffx_xxxx` addresses, matching ESP-IDF's `dw_gdma_new_link_list`.

use core::{
    ptr::{read_volatile, write_volatile},
    sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
};

use crate::{font, timer::delay_ms};

// Peripheral bases (ESP32-P4 rev v1.3)
const GPIO_BASE: usize = 0x500E_0000;
const GPIO_OUT_W1TS: usize = GPIO_BASE + 0x08;
const GPIO_OUT_W1TC: usize = GPIO_BASE + 0x0C;
const GPIO_ENABLE_W1TS: usize = GPIO_BASE + 0x24;
const GPIO_FUNC_OUT_SEL_CFG: usize = GPIO_BASE + 0x554;
const SIG_GPIO_OUT_IDX: u32 = 256;

const IO_MUX_BASE: usize = 0x500E_1000;

const HP_SYS_CLKRST_BASE: usize = 0x500E_6000;
const CLKRST_SOC_CLK_CTRL0: usize = HP_SYS_CLKRST_BASE + 0x14;
const CLKRST_SOC_CLK_CTRL1: usize = HP_SYS_CLKRST_BASE + 0x18;
const CLKRST_PERI_CLK_CTRL0: usize = HP_SYS_CLKRST_BASE + 0x28;
const CLKRST_PERI_CLK_CTRL1: usize = HP_SYS_CLKRST_BASE + 0x2C;
const CLKRST_PERI_CLK_CTRL4: usize = HP_SYS_CLKRST_BASE + 0x38;
const CLKRST_PERI_CLK_CTRL5: usize = HP_SYS_CLKRST_BASE + 0x3C;
const CLKRST_HP_RST_EN1: usize = HP_SYS_CLKRST_BASE + 0xC0;

const PMU_BASE: usize = 0x5011_5000;
const PMU_HP_ACTIVE_HP_CK_POWER: usize = PMU_BASE + 0xAC;
// Factory mapping table `0x0401_0300`:
//   chan 3 (VO3) -> unit 1 -> 0x5011_51c0 / 0x1c4 (VDD_MIPI_DPHY 2.5V)
const LDO_VO3_CFG_REG: usize = PMU_BASE + 0x1C0;
const LDO_VO3_CTL_REG: usize = PMU_BASE + 0x1C4;

const DSI_HOST_BASE: usize = 0x500A_0000;
const DSI_PWR_UP: usize = DSI_HOST_BASE + 0x04;
const DSI_CLKMGR_CFG: usize = DSI_HOST_BASE + 0x08;
const DSI_DPI_VCID: usize = DSI_HOST_BASE + 0x0C;
const DSI_DPI_COLOR_CODING: usize = DSI_HOST_BASE + 0x10;
const DSI_DPI_CFG_POL: usize = DSI_HOST_BASE + 0x14;
const DSI_PCKHDL_CFG: usize = DSI_HOST_BASE + 0x2C;
const DSI_MODE_CFG: usize = DSI_HOST_BASE + 0x34;
const DSI_VID_MODE_CFG: usize = DSI_HOST_BASE + 0x38;
const DSI_VID_PKT_SIZE: usize = DSI_HOST_BASE + 0x3C;
const DSI_VID_NUM_CHUNKS: usize = DSI_HOST_BASE + 0x40;
const DSI_VID_NULL_SIZE: usize = DSI_HOST_BASE + 0x44;
const DSI_VID_HSA_TIME: usize = DSI_HOST_BASE + 0x48;
const DSI_VID_HBP_TIME: usize = DSI_HOST_BASE + 0x4C;
const DSI_VID_HLINE_TIME: usize = DSI_HOST_BASE + 0x50;
const DSI_VID_VSA_LINES: usize = DSI_HOST_BASE + 0x54;
const DSI_VID_VBP_LINES: usize = DSI_HOST_BASE + 0x58;
const DSI_VID_VFP_LINES: usize = DSI_HOST_BASE + 0x5C;
const DSI_VID_VACTIVE_LINES: usize = DSI_HOST_BASE + 0x60;
const DSI_CMD_MODE_CFG: usize = DSI_HOST_BASE + 0x68;
const DSI_GEN_HDR: usize = DSI_HOST_BASE + 0x6C;
const DSI_CMD_PKT_STATUS: usize = DSI_HOST_BASE + 0x74;
const DSI_LPCLK_CTRL: usize = DSI_HOST_BASE + 0x94;
const DSI_PHY_TMR_LPCLK_CFG: usize = DSI_HOST_BASE + 0x98;
const DSI_PHY_TMR_CFG: usize = DSI_HOST_BASE + 0x9C;
const DSI_PHY_RSTZ: usize = DSI_HOST_BASE + 0xA0;
const DSI_PHY_IF_CFG: usize = DSI_HOST_BASE + 0xA4;
const DSI_PHY_STATUS: usize = DSI_HOST_BASE + 0xB0;
const DSI_PHY_TST_CTRL0: usize = DSI_HOST_BASE + 0xB4;
const DSI_PHY_TST_CTRL1: usize = DSI_HOST_BASE + 0xB8;
const DSI_TO_CNT_CFG: usize = DSI_HOST_BASE + 0xF4;

const DSI_BRG_BASE: usize = 0x500A_0800;
const DSI_BRG_CLK_EN: usize = DSI_BRG_BASE + 0x04;
const DSI_BRG_RAW_BUF_THRES: usize = DSI_BRG_BASE + 0x08;
const DSI_BRG_DPI_CTRL: usize = DSI_BRG_BASE + 0x0C;
const DSI_BRG_PIXEL_FMT: usize = DSI_BRG_BASE + 0x18;
const DSI_BRG_DPI_V0: usize = DSI_BRG_BASE + 0x30;
const DSI_BRG_DPI_V1: usize = DSI_BRG_BASE + 0x34;
const DSI_BRG_DPI_H0: usize = DSI_BRG_BASE + 0x38;
const DSI_BRG_DPI_H1: usize = DSI_BRG_BASE + 0x3C;
const DSI_BRG_DPI_CFG: usize = DSI_BRG_BASE + 0x40;
const DSI_BRG_DPI_UPDATE: usize = DSI_BRG_BASE + 0x44;
const DSI_BRG_DPI_START: usize = DSI_BRG_BASE + 0x50;
const DSI_BRG_INT_EN: usize = DSI_BRG_BASE + 0x6C;
const DSI_BRG_BLK_CFG: usize = DSI_BRG_BASE + 0x88;
const DSI_BRG_FIFO_THRES: usize = DSI_BRG_BASE + 0x8C;

const DSI_BRG_FIFO_DAR: u32 = 0x5010_5000;

const DW_GDMA_BASE: usize = 0x5008_1000;
const DW_GDMA_CFG: usize = DW_GDMA_BASE + 0x10;
const DW_GDMA_CH_EN: usize = DW_GDMA_BASE + 0x18;
const DW_GDMA_CH0_SAR: usize = DW_GDMA_BASE + 0x100;
const DW_GDMA_CH0_CFG_LO: usize = DW_GDMA_BASE + 0x120;
const DW_GDMA_CH0_CFG_HI: usize = DW_GDMA_BASE + 0x124;
const DW_GDMA_CH0_LLP_LO: usize = DW_GDMA_BASE + 0x128;
const DW_GDMA_CH0_LLP_HI: usize = DW_GDMA_BASE + 0x12C;
const DW_GDMA_CH0_SWHSSRC: usize = DW_GDMA_BASE + 0x170;
const DW_GDMA_CH0_SWHSDST: usize = DW_GDMA_BASE + 0x178;
const DW_GDMA_CH0_INT_STAT_EN: usize = DW_GDMA_BASE + 0x180;
const DW_GDMA_CH0_INT_STAT: usize = DW_GDMA_BASE + 0x188;
const DW_GDMA_CH0_INT_SIG_EN: usize = DW_GDMA_BASE + 0x190;
const DW_GDMA_CH0_INT_CLEAR: usize = DW_GDMA_BASE + 0x198;

// ESP32-P4 HP L2MEM non-cacheable alias offset (`0x4ffx_xxxx` -> `0x8ffx_xxxx`).
const L2MEM_NC_OFFSET: usize = 0x4000_0000;

// ESP32-P4-Function-EV-Board EK79007 pins (verified from factory firmware)
const GPIO_BACKLIGHT: u32 = 26;
const GPIO_LCD_RST: u32 = 27;

// EK79007 1024x600@60Hz timing (verified from factory firmware)
pub const SCREEN_W: usize = 1024;
pub const SCREEN_H: usize = 600;
const H_ACTIVE: u32 = 1024;
const V_ACTIVE: u32 = 600;
const H_SYNC: u32 = 10;
const H_BP: u32 = 160;
const H_FP: u32 = 160;
const V_SYNC: u32 = 1;
const V_BP: u32 = 23;
const V_FP: u32 = 12;
const DPI_CLOCK_MHZ: u32 = 48; // 240 MHz / 5 = 48 MHz (55.7 Hz exact!)
const LANE_BIT_RATE_MBPS: u32 = 1000;

// Compact internal SRAM framebuffer: 1024 x 60 RGB565 (120 KB), repeated 10x vertically = 1024 x 600.
pub const FB_W: usize = 1024;
pub const FB_H: usize = 60;
const V_REPEAT: usize = SCREEN_H / FB_H; // 10
const ROW_BYTES: usize = FB_W * 2; // 2048 bytes (256 x 64-bit beats)
const FB_BYTES: usize = FB_W * FB_H * 2; // 122,880 bytes

#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct DwGdmaLli {
    sar_lo: u32,
    sar_hi: u32,
    dar_lo: u32,
    dar_hi: u32,
    block_ts: u32,
    reserved: u32,
    llp_lo: u32,
    llp_hi: u32,
    ctl_lo: u32,
    ctl_hi: u32,
    _pad: [u32; 6],
}

// CTL_HI matching ESP32-P4 DW-GDMA silicon writeback (`0x000f_87c0` with LLI_VALID=1).
const CTL_HI_VALID: u32 = (1 << 6) | (15 << 7) | (1 << 15) | (15 << 16) | (1 << 31);

// Track heap-allocated FB and LLI addresses so `draw_ui` and ISR re-arm stay zero-allocation.
static FB_PTR: AtomicUsize = AtomicUsize::new(0);
static LLI_PTR: AtomicUsize = AtomicUsize::new(0);
static LLI_PHYS: AtomicU32 = AtomicU32::new(0);
static DISPLAY_ACTIVE: AtomicBool = AtomicBool::new(false);
static LLI_REARM_RESTARTS: AtomicU32 = AtomicU32::new(0);
static LLI_REARM_COUNT: AtomicU32 = AtomicU32::new(0);

#[inline]
pub(crate) fn is_active() -> bool {
    DISPLAY_ACTIVE.load(Ordering::Acquire)
}

/// Re-arms completed DW-GDMA LLI descriptors (hardware clears `ctl_hi.LLI_VALID` bit 31
/// on completion) so the 600-entry cyclic ring scans out continuously at 55.7 Hz.
/// Called from the timer IRQ at least every 4 ms (well under the 18 ms frame period).
pub(crate) fn service_lli_ring() {
    if !DISPLAY_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let ptr = LLI_PTR.load(Ordering::Acquire);
    if ptr == 0 {
        return;
    }
    unsafe {
        let lli_nc = ptr as *mut DwGdmaLli;
        let mut rearmed = 0u32;
        for y in 0..SCREEN_H {
            let ctl_hi_ptr = &raw mut (*lli_nc.add(y)).ctl_hi;
            if (read_volatile(ctl_hi_ptr) & (1 << 31)) == 0 {
                write_volatile(ctl_hi_ptr, CTL_HI_VALID);
                rearmed += 1;
            }
        }
        if rearmed > 0 {
            core::arch::asm!("fence rw, rw", options(nostack, preserves_flags));
            LLI_REARM_COUNT.fetch_add(rearmed, Ordering::Relaxed);
        }
        let int_stat = rd(DW_GDMA_CH0_INT_STAT);
        let ch_en = rd(DW_GDMA_CH_EN);
        if (int_stat & 0x2000) != 0 || (ch_en & 1) == 0 {
            // Full safety recovery: ensure every node is valid, reload LLP_LO, and re-enable CH0.
            for y in 0..SCREEN_H {
                write_volatile(&raw mut (*lli_nc.add(y)).ctl_hi, CTL_HI_VALID);
            }
            core::arch::asm!("fence rw, rw", options(nostack, preserves_flags));
            wr(DW_GDMA_CH0_INT_CLEAR, 0xFFFF_FFFF);
            let lli_phys = LLI_PHYS.load(Ordering::Acquire);
            if lli_phys != 0 {
                wr(DW_GDMA_CH0_LLP_LO, (lli_phys & !0x3F) | 1);
                wr(DW_GDMA_CH0_LLP_HI, 0);
            }
            wr(DW_GDMA_CH_EN, 0x101);
            LLI_REARM_RESTARTS.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Diagnostic snapshot returned from display bring-up.
#[derive(Clone, Copy, Debug)]
pub struct DisplayInitStatus {
    pub host_version: u32,
    pub phy_status: u32,
    pub phy_after: u32,
    pub pll_locked: bool,
    pub stopstate_ok: bool,
    pub dcs_cmds_sent: u32,
    pub dcs_timeouts: u32,
    pub host_int0: u32,
    pub host_int1: u32,
    pub fb_addr: usize,
    pub lli_addr: usize,
    pub gdma_ch_en: u32,
    pub gdma_sar_cur: u32,
    pub gdma_sar_next: u32,
    pub gdma_sar_later: u32,
    pub gdma_int_stat: u32,
    pub gdma_int_after: u32,
    pub rearm_nodes: u32,
    pub rearm_restarts: u32,
}

/// Telemetry passed to the live 1 Hz LCD status UI renderer.
#[derive(Clone, Copy)]
pub struct DisplayStats {
    pub all_pass: bool,
    pub fifo_ok: bool,
    pub rr_ok: bool,
    pub dl_ok: bool,
    pub mq_ok: Option<bool>,
    pub eg_ok: Option<bool>,
    pub nt_ok: Option<bool>,
    pub uptime_ms: u64,
    pub irqs: u64,
    pub frame: u64,
    pub heap_sum: u32,
    pub rr_switches: u32,
    pub cbs_hits: u32,
}

#[inline]
const fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    (((r as u16) & 0xF8) << 8) | (((g as u16) & 0xFC) << 3) | ((b as u16) >> 3)
}

// Palette (crisp dark-mode dashboard theme)
const COL_BG: u16 = rgb565(10, 18, 34);
const COL_PANEL: u16 = rgb565(18, 30, 52);
const COL_HEADER: u16 = rgb565(14, 116, 168);
const COL_BORDER: u16 = rgb565(42, 74, 114);
const COL_MUTED: u16 = rgb565(148, 163, 184);
const COL_MUTED_BG: u16 = rgb565(30, 41, 59);
const COL_TEXT: u16 = rgb565(226, 232, 240);
const COL_CYAN: u16 = rgb565(56, 189, 248);
const COL_GREEN: u16 = rgb565(34, 197, 94);
const COL_GREEN_BG: u16 = rgb565(16, 74, 44);
const COL_RED: u16 = rgb565(239, 68, 68);
const COL_RED_BG: u16 = rgb565(92, 24, 30);
const COL_AMBER: u16 = rgb565(250, 204, 21);

#[inline]
unsafe fn rd(addr: usize) -> u32 {
    unsafe { read_volatile(addr as *const u32) }
}

#[inline]
unsafe fn wr(addr: usize, val: u32) {
    unsafe { write_volatile(addr as *mut u32, val) }
}

fn gpio_config_output(gpio: u32, initial_high: bool) {
    unsafe {
        let io_mux = IO_MUX_BASE + 4 + (gpio as usize) * 4;
        let mut mux = rd(io_mux);
        mux &= !((0x7 << 12) | (1 << 9));
        mux |= (1 << 12) | (2 << 10);
        wr(io_mux, mux);

        wr(
            GPIO_FUNC_OUT_SEL_CFG + (gpio as usize) * 4,
            SIG_GPIO_OUT_IDX,
        );

        let mask = 1u32 << gpio;
        if initial_high {
            wr(GPIO_OUT_W1TS, mask);
        } else {
            wr(GPIO_OUT_W1TC, mask);
        }
        wr(GPIO_ENABLE_W1TS, mask);
    }
}

fn gpio_set(gpio: u32, high: bool) {
    unsafe {
        let mask = 1u32 << gpio;
        if high {
            wr(GPIO_OUT_W1TS, mask);
        } else {
            wr(GPIO_OUT_W1TC, mask);
        }
    }
}

fn phy_tst_write(addr: u8, data: u8) {
    unsafe {
        wr(DSI_PHY_TST_CTRL0, 0);
        wr(DSI_PHY_TST_CTRL1, 0x0001_0000 | (addr as u32));
        wr(DSI_PHY_TST_CTRL0, 2);
        wr(DSI_PHY_TST_CTRL0, 0);
        wr(DSI_PHY_TST_CTRL1, data as u32);
        wr(DSI_PHY_TST_CTRL0, 2);
        wr(DSI_PHY_TST_CTRL0, 0);
    }
}

fn compute_pll_mn(ref_mhz: u32, target_mbps: u32) -> (u32, u32) {
    let min_m = core::cmp::max(1, ref_mhz / 40);
    let max_m = core::cmp::max(min_m, ref_mhz / 5);
    let mut best_m = 1u32;
    let mut best_n = 25u32;
    let mut best_err = u32::MAX;
    for m in min_m..=max_m {
        let n = (target_mbps * m + ref_mhz / 2) / ref_mhz;
        if (1..=512).contains(&n) {
            let actual = ref_mhz * n / m;
            let err = actual.abs_diff(target_mbps);
            if err < best_err {
                best_err = err;
                best_m = m;
                best_n = n;
                if err == 0 {
                    break;
                }
            }
        }
    }
    (best_m, best_n)
}

fn dsi_dcs_write_short(cmd: u8, param: Option<u8>) -> bool {
    unsafe {
        let mut spins = 0u32;
        while rd(DSI_CMD_PKT_STATUS) & (1 << 1) != 0 {
            spins += 1;
            if spins > 200_000 {
                return false;
            }
            core::hint::spin_loop();
        }
        let hdr = match param {
            None => 0x05u32 | ((cmd as u32) << 8),
            Some(p) => 0x15u32 | ((cmd as u32) << 8) | ((p as u32) << 16),
        };
        wr(DSI_GEN_HDR, hdr);
        let mut wait = 0u32;
        while rd(DSI_CMD_PKT_STATUS) & 1 == 0 {
            wait += 1;
            if wait > 200_000 {
                return false;
            }
            core::hint::spin_loop();
        }
        true
    }
}

/// Initializes LDO VO3 (2.5V), MIPI-DSI Host/D-PHY, EK79007 panel, DSI Bridge, DW-GDMA
/// continuous cyclic framebuffer scanout, and the LCD backlight.
///
/// The caller supplies a 64-byte-aligned backing buffer for the `1024 x 60` RGB565
/// framebuffer (`122,880` bytes) and the 600-entry DW-GDMA LLI ring (`38,400` bytes).
pub fn init_ek79007_fb(
    fb_buf: *mut u16,
    lli_buf: *mut u8,
    initial_stats: &DisplayStats,
) -> DisplayInitStatus {
    debug_assert_eq!(fb_buf as usize % 64, 0);
    debug_assert_eq!(lli_buf as usize % 64, 0);

    let fb_phys = fb_buf as usize;
    let lli_phys = lli_buf as usize;
    let fb_nc = fb_phys.wrapping_add(L2MEM_NC_OFFSET);
    let lli_nc = lli_phys.wrapping_add(L2MEM_NC_OFFSET) as *mut DwGdmaLli;

    FB_PTR.store(fb_nc, Ordering::Release);
    LLI_PTR.store(lli_nc as usize, Ordering::Release);
    LLI_PHYS.store(lli_phys as u32, Ordering::Release);

    // Draw initial UI through the non-cacheable alias before DMA starts.
    draw_ui(initial_stats);

    unsafe {
        // 1. Power on LDO_VO3 (chan_id=3 -> unit_id=1 -> 0x5011_51c0/c4) at 2500 mV.
        let mut cfg = rd(LDO_VO3_CFG_REG);
        cfg &= !(1 << 14);
        cfg |= 1 << 7;
        cfg &= !(0x1F << 9);
        wr(LDO_VO3_CFG_REG, cfg);

        let mut ctl = rd(LDO_VO3_CTL_REG);
        ctl &= !0xF000_0000;
        ctl |= 9 << 28;
        ctl &= !(0x7 << 23);
        ctl |= 6 << 23;
        ctl |= 1 << 26;
        wr(LDO_VO3_CTL_REG, ctl);
        delay_ms(5);
        wr(LDO_VO3_CFG_REG, rd(LDO_VO3_CFG_REG) | 0x100);
        delay_ms(5);

        // 2. Ensure SPLL (480 MHz) + CPLL + XTAL are powered on.
        wr(
            PMU_HP_ACTIVE_HP_CK_POWER,
            rd(PMU_HP_ACTIVE_HP_CK_POWER) | 0x7000_0000,
        );
        delay_ms(2);

        // 3. Enable MIPI-DSI and DW-GDMA clocks and pulse resets in HP_SYS_CLKRST.
        wr(CLKRST_SOC_CLK_CTRL0, rd(CLKRST_SOC_CLK_CTRL0) | (1 << 13)); // DW-GDMA AXI clk
        wr(
            CLKRST_SOC_CLK_CTRL1,
            rd(CLKRST_SOC_CLK_CTRL1) | (1 << 12) | (1 << 5),
        ); // DSI + DW-GDMA

        let rst1 = rd(CLKRST_HP_RST_EN1);
        wr(CLKRST_HP_RST_EN1, rst1 | (1 << 26) | (1 << 21)); // DSI + DW-GDMA reset
        delay_ms(1);
        wr(CLKRST_HP_RST_EN1, rst1 & !((1 << 26) | (1 << 21)));

        // PHY PLL ref clock source 4 (PLL_F20M = CTRL1 bit 8) + PLL_F240M gate (CTRL0 bit 30,
        // factory 0x480681ee -> 0x4806cf84!) + DPI clock = 240 MHz / 5 = 48 MHz.
        wr(CLKRST_PERI_CLK_CTRL0, rd(CLKRST_PERI_CLK_CTRL0) | (1 << 30));
        wr(CLKRST_PERI_CLK_CTRL1, rd(CLKRST_PERI_CLK_CTRL1) | (1 << 8));
        let ctrl0 = rd(CLKRST_PERI_CLK_CTRL0);
        let spll_div = ((ctrl0 >> 16) & 0xFF) + 1;
        let ref_clk_mhz = core::cmp::max(1, 480 / spll_div);
        wr(CLKRST_PERI_CLK_CTRL4, (rd(CLKRST_PERI_CLK_CTRL4) << 2) >> 2);
        // ctrl5: bits [1:0]=3 (PHY ref/host), [6:5]=1 (0x20 = PLL_F240M, factory 0x4806820a!),
        //        [15:8]=4 (div 5 -> true 48.0 MHz), bit 7=1 (DPI en).
        let mut c5 = rd(CLKRST_PERI_CLK_CTRL5);
        c5 &= !((0xFF << 8) | 0x60);
        c5 |= (4 << 8) | 0x80 | 0x20 | 0x3;
        wr(CLKRST_PERI_CLK_CTRL5, c5);

        let host_version = rd(DSI_HOST_BASE);

        // 4. Power up DSI Host & D-PHY (2 data lanes).
        wr(DSI_PWR_UP, 0);
        wr(DSI_PHY_IF_CFG, (rd(DSI_PHY_IF_CFG) & !0x3) | 1);
        wr(DSI_PWR_UP, rd(DSI_PWR_UP) | 1);

        wr(DSI_PHY_RSTZ, rd(DSI_PHY_RSTZ) | 1);
        wr(DSI_PHY_RSTZ, rd(DSI_PHY_RSTZ) & !2);
        delay_ms(1);
        wr(DSI_PHY_RSTZ, rd(DSI_PHY_RSTZ) | 2);
        wr(DSI_PHY_RSTZ, rd(DSI_PHY_RSTZ) | 4);
        wr(DSI_PHY_RSTZ, rd(DSI_PHY_RSTZ) | 8);

        // 5. Configure D-PHY PLL for 1000 Mbps.
        let (pll_m, pll_n) = compute_pll_mn(ref_clk_mhz, LANE_BIT_RATE_MBPS);
        phy_tst_write(0x44, 0x2A << 1);
        phy_tst_write(0x19, 0x30);
        phy_tst_write(0x17, (pll_m.saturating_sub(1) & 0xFF) as u8);
        let n_m1 = pll_n.saturating_sub(1);
        phy_tst_write(0x18, (n_m1 & 0x1F) as u8);
        phy_tst_write(0x18, (0x80 | ((n_m1 >> 5) & 0x0F)) as u8);

        let mut phy_status = 0u32;
        for _ in 0..50 {
            phy_status = rd(DSI_PHY_STATUS);
            if (phy_status & 0x95) == 0x95 {
                break;
            }
            delay_ms(1);
        }
        let pll_locked = (phy_status & 1) != 0;
        let stopstate_ok = (phy_status & 0x94) == 0x94;

        // 6. Configure DSI Host packet handling, LP timers, and command mode.
        wr(DSI_MODE_CFG, 1);
        wr(DSI_LPCLK_CTRL, 0);
        wr(DSI_PHY_TMR_CFG, (0x0032 << 16) | 0x0068);
        wr(DSI_PHY_TMR_LPCLK_CFG, (0x002E << 16) | 0x0080);
        wr(DSI_PCKHDL_CFG, (rd(DSI_PCKHDL_CFG) | 0x19) & !0x20);
        wr(DSI_TO_CNT_CFG, (rd(DSI_TO_CNT_CFG) & !0x7FFF) | 0x1770);
        wr(DSI_CLKMGR_CFG, (10 << 8) | 7);
        wr(DSI_PHY_IF_CFG, (rd(DSI_PHY_IF_CFG) & !0xFF00) | (63 << 8));
        wr(DSI_CMD_MODE_CFG, 0x010F_7F02);

        // Configure DPI timings on DSI Host (burst mode, LP during porches, NO VPG).
        wr(DSI_DPI_VCID, 0);
        wr(DSI_DPI_COLOR_CODING, 0x0); // RGB565 config 1
        wr(DSI_DPI_CFG_POL, 0);
        wr(DSI_VID_PKT_SIZE, H_ACTIVE);
        wr(DSI_VID_NUM_CHUNKS, 0);
        wr(DSI_VID_NULL_SIZE, 0);

        let lane_byte_mhz = LANE_BIT_RATE_MBPS / 8;
        let h_total = H_ACTIVE + H_SYNC + H_BP + H_FP;
        let v_total = V_ACTIVE + V_SYNC + V_BP + V_FP;
        wr(DSI_VID_HSA_TIME, (H_SYNC * lane_byte_mhz) / DPI_CLOCK_MHZ);
        wr(DSI_VID_HBP_TIME, (H_BP * lane_byte_mhz) / DPI_CLOCK_MHZ);
        wr(
            DSI_VID_HLINE_TIME,
            (h_total * lane_byte_mhz) / DPI_CLOCK_MHZ,
        );
        wr(DSI_VID_VSA_LINES, V_SYNC);
        wr(DSI_VID_VBP_LINES, V_BP);
        wr(DSI_VID_VFP_LINES, V_FP);
        wr(DSI_VID_VACTIVE_LINES, V_ACTIVE);
        // Exact factory DSI_VID_MODE_CFG (0x4806834e): burst mode + lp_cmd_en, VPG disabled.
        wr(DSI_VID_MODE_CFG, 0x4002);

        // 7. Hardware reset EK79007 via GPIO 27 (backlight off during init).
        gpio_config_output(GPIO_BACKLIGHT, false);
        gpio_config_output(GPIO_LCD_RST, true);
        delay_ms(10);
        gpio_set(GPIO_LCD_RST, false);
        delay_ms(10);
        gpio_set(GPIO_LCD_RST, true);
        delay_ms(20);

        // 8. Send exact factory EK79007 DCS initialization sequence (including 0xB2=0x10 for RGB565!).
        let init_cmds: &[(u8, Option<u8>, u32)] = &[
            (0xB2, Some(0x10), 0), // RGB565 (16-bit) interface pixel format (factory 0x48064d8a!)
            (0x80, Some(0x8B), 0),
            (0x81, Some(0x78), 0),
            (0x82, Some(0x84), 0),
            (0x83, Some(0x88), 0),
            (0x84, Some(0xA8), 0),
            (0x85, Some(0xE3), 0),
            (0x86, Some(0x88), 0),
            (0x11, None, 120), // Sleep Out
            (0x29, None, 20),  // Display On
        ];
        let mut dcs_cmds_sent = 0u32;
        let mut dcs_timeouts = 0u32;
        for &(cmd, param, dly) in init_cmds {
            if dsi_dcs_write_short(cmd, param) {
                dcs_cmds_sent += 1;
            } else {
                dcs_timeouts += 1;
            }
            if dly > 0 {
                delay_ms(dly);
            }
        }

        // 9. Build 600-entry cyclic DW-GDMA LLI ring (10x vertical repeat of 1024 x 60 FB).
        // Write descriptors through the non-cacheable `0x8ffx_xxxx` alias so DW-GDMA sees them
        // immediately in physical L2MEM, while keeping physical `0x4ffx_xxxx` in sar_lo/llp_lo.
        let lli_phys_arr = lli_phys as *const DwGdmaLli;
        let ctl_lo: u32 = 1 | (1 << 6) | (3 << 8) | (3 << 11) | (8 << 14) | (7 << 18);
        let ctl_hi: u32 = CTL_HI_VALID;
        for y in 0..SCREEN_H {
            let next_y = (y + 1) % SCREEN_H;
            let next_phys = lli_phys_arr.add(next_y) as u32;
            let row_phys = (fb_phys + (y / V_REPEAT) * ROW_BYTES) as u32;
            lli_nc.add(y).write_volatile(DwGdmaLli {
                sar_lo: row_phys,
                sar_hi: 0,
                dar_lo: DSI_BRG_FIFO_DAR,
                dar_hi: 0,
                block_ts: (ROW_BYTES / 8 - 1) as u32, // 255 beats of 8 bytes = 2048 bytes
                reserved: 0,
                llp_lo: (next_phys & !0x3F) | 1, // lms=1 (HP L2MEM)
                llp_hi: 0,
                ctl_lo,
                ctl_hi,
                _pad: [0; 6],
            });
        }
        core::arch::asm!("fence rw, rw", options(nostack, preserves_flags));

        // 10. Configure DSI Bridge (0x500a_0800) using exact factory RMW sequence
        // (leaving 0x500a_0810 at its hardware reset default 0x0320_0400).
        wr(DSI_BRG_PIXEL_FMT, (rd(DSI_BRG_PIXEL_FMT) & !0x7F) | 0x02); // RGB565, RGB order
        wr(DSI_BRG_DPI_H0, (H_ACTIVE << 16) | h_total); // factory 0x4806c2f4
        wr(DSI_BRG_DPI_H1, (H_SYNC << 16) | H_BP); // factory 0x4806c312
        wr(DSI_BRG_DPI_V0, (V_ACTIVE << 16) | v_total); // factory 0x4806c390
        wr(DSI_BRG_DPI_V1, (V_SYNC << 16) | V_BP); // factory 0x4806c3b6
        let frame_beats_64 = (H_ACTIVE * V_ACTIVE * 16) >> 6; // 153,600
        wr(
            DSI_BRG_DPI_CTRL,
            (rd(DSI_BRG_DPI_CTRL) & 0xFFC0_0000) | frame_beats_64,
        );
        wr(DSI_BRG_DPI_CTRL, rd(DSI_BRG_DPI_CTRL) | (1 << 31));
        wr(
            DSI_BRG_DPI_CFG,
            (rd(DSI_BRG_DPI_CFG) & 0xFFFF_000F) | (H_ACTIVE << 4),
        );
        wr(DSI_BRG_BLK_CFG, rd(DSI_BRG_BLK_CFG) & !1);
        wr(DSI_BRG_BLK_CFG, (rd(DSI_BRG_BLK_CFG) & !0xF0) | 0x10);
        wr(DSI_BRG_INT_EN, rd(DSI_BRG_INT_EN) & !0xF000_0000);
        wr(
            DSI_BRG_RAW_BUF_THRES,
            (rd(DSI_BRG_RAW_BUF_THRES) & !0x0FFF) | 0x100,
        );
        wr(
            DSI_BRG_FIFO_THRES,
            (rd(DSI_BRG_FIFO_THRES) & !0x07FF) | 0x300,
        );
        wr(DSI_BRG_CLK_EN, rd(DSI_BRG_CLK_EN) | 1);
        wr(DSI_BRG_DPI_UPDATE, rd(DSI_BRG_DPI_UPDATE) | 1);

        // 11. Configure & start DW-GDMA Channel 0 in cyclic LLI MEM2PER mode (factory 0x4807734a).
        wr(DW_GDMA_BASE + 0x58, rd(DW_GDMA_BASE + 0x58) | 1); // DW_GDMA soft reset
        while (rd(DW_GDMA_BASE + 0x58) & 1) != 0 {
            core::hint::spin_loop();
        }
        wr(DW_GDMA_CFG, 1); // DMAC_EN = 1
        wr(DW_GDMA_CH_EN, 0x100); // Ensure ch0 disabled
        wr(DW_GDMA_CH0_CFG_LO, 0xF); // src/dst multblk_type = 3 (LLI)
        // tt_fc = 1 (MEM2PER), hs_sel_src = 0, hs_sel_dst = 0, chan_prio = 1,
        // src_osr_lmt = 4 (5-1), dst_osr_lmt = 1 (2-1).
        let cfg_hi: u32 = 1 | (1 << 17) | (4 << 23) | (1 << 27);
        wr(DW_GDMA_CH0_CFG_HI, cfg_hi);
        wr(DW_GDMA_CH0_SWHSSRC, 0);
        wr(DW_GDMA_CH0_SWHSDST, 0);
        wr(DW_GDMA_CH0_INT_STAT_EN, 0xFFFF_FFFF);
        wr(DW_GDMA_CH0_INT_SIG_EN, 0);
        wr(DW_GDMA_CH0_INT_CLEAR, 0xFFFF_FFFF);
        wr(DW_GDMA_CH0_LLP_LO, ((lli_phys as u32) & !0x3F) | 1);
        wr(DW_GDMA_CH0_LLP_HI, 0);
        LLI_REARM_COUNT.store(0, Ordering::Release);
        LLI_REARM_RESTARTS.store(0, Ordering::Release);
        DISPLAY_ACTIVE.store(true, Ordering::Release);
        crate::timer::arm_display_refresh_tick();
        wr(DW_GDMA_CH_EN, 0x101); // Enable ch0!

        // Clear sticky DSI Host error flags right before entering Video Mode.
        let _ = rd(DSI_HOST_BASE + 0xBC);
        let _ = rd(DSI_HOST_BASE + 0xC0);

        // 12. Switch DSI Host to Video Mode and start DSI Bridge DPI scanout (factory 0x48067c36).
        wr(DSI_MODE_CFG, rd(DSI_MODE_CFG) & !1); // Video Mode!
        wr(DSI_LPCLK_CTRL, rd(DSI_LPCLK_CTRL) | 2); // auto_clklane_ctrl
        wr(DSI_LPCLK_CTRL, rd(DSI_LPCLK_CTRL) | 1); // phy_txrequestclkhs
        wr(DSI_BRG_DPI_CFG, rd(DSI_BRG_DPI_CFG) | 1);
        wr(DSI_BRG_DPI_UPDATE, rd(DSI_BRG_DPI_UPDATE) | 1);
        wr(DSI_BRG_BASE + 0x74, 0xFFFF_FFFF); // clear BRG INT_CLR
        wr(DSI_BRG_DPI_START, rd(DSI_BRG_DPI_START) | 1);

        // 13. Turn on LCD backlight (GPIO 26 = HIGH, 100%) and verify continuous multi-frame scanout.
        delay_ms(20);
        gpio_set(GPIO_BACKLIGHT, true);
        let gdma_sar_cur = rd(DW_GDMA_CH0_SAR);
        let gdma_int_stat = rd(DW_GDMA_CH0_INT_STAT);
        wr(DW_GDMA_CH0_INT_CLEAR, 0xFFFF_FFFF);
        delay_ms(50);
        let gdma_sar_next = rd(DW_GDMA_CH0_SAR);
        delay_ms(50);
        let gdma_sar_later = rd(DW_GDMA_CH0_SAR);
        let gdma_int_after = rd(DW_GDMA_CH0_INT_STAT);

        DisplayInitStatus {
            host_version,
            phy_status,
            phy_after: rd(DSI_PHY_STATUS),
            pll_locked,
            stopstate_ok,
            dcs_cmds_sent,
            dcs_timeouts,
            host_int0: rd(DSI_HOST_BASE + 0xBC),
            host_int1: rd(DSI_HOST_BASE + 0xC0),
            fb_addr: fb_phys,
            lli_addr: lli_phys,
            gdma_ch_en: rd(DW_GDMA_CH_EN),
            gdma_sar_cur,
            gdma_sar_next,
            gdma_sar_later,
            gdma_int_stat,
            gdma_int_after,
            rearm_nodes: LLI_REARM_COUNT.load(Ordering::Relaxed),
            rearm_restarts: LLI_REARM_RESTARTS.load(Ordering::Relaxed),
        }
    }
}

/// Returns the byte count required for the framebuffer and LLI allocations.
pub const fn required_buffer_bytes() -> (usize, usize) {
    (FB_BYTES, SCREEN_H * core::mem::size_of::<DwGdmaLli>())
}

/// Returns `(rearm_nodes, rearm_restarts, gdma_ch_en, corrupt_lli_nodes)` once the display is active.
pub fn dma_status() -> Option<(u32, u32, u32, u32)> {
    if !DISPLAY_ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    let ptr = LLI_PTR.load(Ordering::Acquire);
    if ptr == 0 {
        return None;
    }
    let expected_ts = (ROW_BYTES / 8 - 1) as u32;
    let mut corrupt = 0u32;
    unsafe {
        let lli_nc = ptr as *const DwGdmaLli;
        for y in 0..SCREEN_H {
            let node = lli_nc.add(y);
            let dar = read_volatile(&raw const (*node).dar_lo);
            let ts = read_volatile(&raw const (*node).block_ts);
            let llp = read_volatile(&raw const (*node).llp_lo);
            if dar != DSI_BRG_FIFO_DAR || ts != expected_ts || (llp & 1) == 0 {
                corrupt += 1;
            }
        }
        Some((
            LLI_REARM_COUNT.load(Ordering::Relaxed),
            LLI_REARM_RESTARTS.load(Ordering::Relaxed),
            rd(DW_GDMA_CH_EN),
            corrupt,
        ))
    }
}

#[inline]
fn fill_rect(fb: &mut [u16], x: usize, y: usize, w: usize, h: usize, color: u16) {
    let x1 = core::cmp::min(x + w, FB_W);
    let y1 = core::cmp::min(y + h, FB_H);
    for row in y..y1 {
        let base = row * FB_W;
        for col in x..x1 {
            fb[base + col] = color;
        }
    }
}

fn draw_rect_border(fb: &mut [u16], x: usize, y: usize, w: usize, h: usize, color: u16) {
    fill_rect(fb, x, y, w, 1, color);
    fill_rect(fb, x, y + h - 1, w, 1, color);
    fill_rect(fb, x, y, 3, h, color);
    fill_rect(fb, x + w - 3, y, 3, h, color);
}

#[derive(Clone, Copy)]
struct TextStyle {
    fg: u16,
    bg: Option<u16>,
    sx: usize,
    sy: usize,
}

impl TextStyle {
    const fn scale_4x(fg: u16, bg: u16) -> Self {
        Self {
            fg,
            bg: Some(bg),
            sx: 4,
            sy: 1,
        }
    }
}

/// Draws an 8x8 ASCII glyph with the given horizontal/vertical scale and colors.
fn draw_char(fb: &mut [u16], x: usize, y: usize, ch: u8, style: TextStyle) {
    let rows = font::glyph(ch);
    for (gy, &bits) in rows.iter().enumerate() {
        for r in 0..style.sy {
            let py = y + gy * style.sy + r;
            if py >= FB_H {
                return;
            }
            let base = py * FB_W;
            for gx in 0..8 {
                let on = (bits & (0x80 >> gx)) != 0;
                let col_start = x + gx * style.sx;
                if col_start + style.sx > FB_W {
                    break;
                }
                if on {
                    for c in 0..style.sx {
                        fb[base + col_start + c] = style.fg;
                    }
                } else if let Some(b) = style.bg {
                    for c in 0..style.sx {
                        fb[base + col_start + c] = b;
                    }
                }
            }
        }
    }
}

fn draw_str(fb: &mut [u16], mut x: usize, y: usize, s: &[u8], style: TextStyle) {
    let adv = 8 * style.sx;
    for &b in s {
        draw_char(fb, x, y, b, style);
        x += adv;
        if x + adv > FB_W {
            break;
        }
    }
}

fn draw_badge_4x(fb: &mut [u16], x: usize, y: usize, ok: Option<bool>) {
    let (bg, fg, label) = match ok {
        Some(true) => (COL_GREEN_BG, COL_GREEN, b"[PASS]" as &[u8]),
        Some(false) => (COL_RED_BG, COL_RED, b"[FAIL]" as &[u8]),
        None => (COL_MUTED_BG, COL_MUTED, b"[N/A ]" as &[u8]),
    };
    fill_rect(fb, x, y, 6 * 32, 8, bg);
    draw_str(fb, x, y, label, TextStyle::scale_4x(fg, bg));
}

fn fmt_u64_dec(mut v: u64, out: &mut [u8; 20]) -> &[u8] {
    if v == 0 {
        out[19] = b'0';
        return &out[19..];
    }
    let mut i = 20;
    while v > 0 && i > 0 {
        i -= 1;
        out[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    &out[i..]
}

fn fmt_2d(v: u64, buf: &mut [u8], pos: usize) {
    buf[pos] = b'0' + ((v / 10) % 10) as u8;
    buf[pos + 1] = b'0' + (v % 10) as u8;
}

/// Renders the ArceOS / TGOSKits boot success status dashboard into the `1024 x 60` framebuffer.
/// With `sx = 4, sy = 1` on our 10x-repeated FB, each char is `32 x 80` physical px (bold & sharp).
pub fn draw_ui(stats: &DisplayStats) {
    let ptr = FB_PTR.load(Ordering::Acquire);
    if ptr == 0 {
        return;
    }
    let fb = unsafe { core::slice::from_raw_parts_mut(ptr as *mut u16, FB_W * FB_H) };

    // Background & outer border
    fill_rect(fb, 0, 0, FB_W, FB_H, COL_BG);
    draw_rect_border(fb, 8, 1, FB_W - 16, FB_H - 2, COL_BORDER);

    // Row 0 (FB y=2..11): Header banner `ARCEOS ESP32-P4` + `[ONLINE]` pill
    fill_rect(fb, 16, 2, FB_W - 32, 9, COL_HEADER);
    draw_str(
        fb,
        32,
        3,
        b"ARCEOS ESP32-P4",
        TextStyle::scale_4x(COL_TEXT, COL_HEADER),
    );
    let (pill_bg, pill_fg, pill_txt) = if stats.all_pass {
        (COL_GREEN_BG, COL_GREEN, b"[ONLINE]" as &[u8])
    } else {
        (COL_RED_BG, COL_RED, b"[FAULT!]" as &[u8])
    };
    fill_rect(fb, 736, 2, 8 * 32 + 8, 9, pill_bg);
    draw_str(fb, 740, 3, pill_txt, TextStyle::scale_4x(pill_fg, pill_bg));

    // Row 1 (FB y=12..20): Hardware subtitle
    draw_str(
        fb,
        32,
        12,
        b"EK79007 1024x600  RV32  NO-MMU",
        TextStyle::scale_4x(COL_CYAN, COL_BG),
    );

    // Rows 2..4 (FB y=21..47): Main 2-column test panel for all 6 Dir1 & Dir2 checks
    fill_rect(fb, 16, 21, FB_W - 32, 27, COL_PANEL);
    draw_rect_border(fb, 16, 21, FB_W - 32, 27, COL_BORDER);

    type CheckPair = (&'static [u8], Option<bool>, &'static [u8], Option<bool>);
    let pairs: [CheckPair; 3] = [
        (b"FIFO", Some(stats.fifo_ok), b"MQ  ", stats.mq_ok),
        (b"RR  ", Some(stats.rr_ok), b"EG  ", stats.eg_ok),
        (b"EDF ", Some(stats.dl_ok), b"NT  ", stats.nt_ok),
    ];
    let label_style = TextStyle::scale_4x(COL_TEXT, COL_PANEL);
    for (i, &(l_name, l_ok, r_name, r_ok)) in pairs.iter().enumerate() {
        let ry = 22 + i * 9;
        draw_str(fb, 32, ry, l_name, label_style);
        draw_badge_4x(fb, 192, ry, l_ok);
        draw_str(fb, 544, ry, r_name, label_style);
        draw_badge_4x(fb, 704, ry, r_ok);
    }

    // Row 5 (FB y=49..57): Live telemetry bar
    let up_s = stats.uptime_ms / 1000;
    let mut line = [b' '; 30];
    line[0..3].copy_from_slice(b"UP ");
    fmt_2d(up_s / 3600, &mut line, 3);
    line[5] = b':';
    fmt_2d((up_s % 3600) / 60, &mut line, 6);
    line[8] = b':';
    fmt_2d(up_s % 60, &mut line, 9);
    line[13..18].copy_from_slice(b"IRQS ");
    let mut num = [0u8; 20];
    let ds = fmt_u64_dec(stats.irqs, &mut num);
    let cp = core::cmp::min(ds.len(), 7);
    line[18..18 + cp].copy_from_slice(&ds[..cp]);
    let spin = *b"|/-\\";
    line[27] = b'[';
    line[28] = spin[(stats.frame as usize) % 4];
    line[29] = b']';
    draw_str(fb, 32, 49, &line, TextStyle::scale_4x(COL_AMBER, COL_BG));

    // Animated heartbeat bar along bottom edge (FB y=57..59)
    fill_rect(fb, 32, 57, FB_W - 64, 2, COL_PANEL);
    let bar_w = FB_W - 64;
    let pos = ((stats.frame as usize) * 80) % (bar_w - 160);
    fill_rect(
        fb,
        32 + pos,
        57,
        160,
        2,
        if stats.all_pass { COL_GREEN } else { COL_RED },
    );

    unsafe {
        core::arch::asm!("fence rw, rw", options(nostack, preserves_flags));
    }
}
