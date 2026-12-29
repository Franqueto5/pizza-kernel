use alloc::boxed::Box;
use alloc::vec;

use esp_hal::{
    gpio::{Level, Output, OutputConfig},
    peripherals::{GPIO6, GPIO7, GPIO8, GPIO9, GPIO10, GPIO11, GPIO12, GPIO13, GPIO47, GPIO48},
};

use crate::drivers::c6_proto::{self, ApRecord, RpcEnvelope};
use crate::drivers::sdhost::{
    self, CMD_CHECK_CRC, CMD_RESP_EXPECT, CMD_SEND_INIT, CMD_WAIT_PRVDATA, SdHostError,
};
use crate::kernel::{
    C6Command, Event, EventBus, EventMask, FsCommand, FsStr, NetCommand, RtcCommand, Slice, WifiCommand,
    WifiConnectRequest,
};
use crate::net::{NetStack, TxQueue, WgetFsAction};
use crate::platform::{console, dma_irq, mmio, system};

const C6_SLOT: u8 = 1;
const PIN_CLK: usize = 11;
const PIN_CMD: usize = 6;
const PIN_D0: usize = 7;
const PIN_D1: usize = 8;
const PIN_D2: usize = 9;
const PIN_D3: usize = 10;

// Registros CCCR / FBR (Función 0) según especificación SDIO 3.0
const CCCR_SDIO_REV: u32 = 0x00;
const CCCR_IO_EN: u32 = 0x02;
const CCCR_IO_RDY: u32 = 0x03;
const CCCR_INT_EN: u32 = 0x04;
const CCCR_BUS_IF: u32 = 0x07;
const CCCR_CARD_CAP: u32 = 0x08;
const CCCR_CIS_PTR_0: u32 = 0x09;
const CCCR_F0_BLKSIZE_0: u32 = 0x10;
const FBR1_BLKSIZE_0: u32 = 0x110;

// Registros SLCHOST del ESP32-C6 (mapeados en Función 1, ventana 0x0000..0x03FF)
const SLCHOST_TOKEN_RDATA: u32 = 0x0044;
const SLCHOST_INT_RAW: u32 = 0x0050;
const SLCHOST_INT_ST: u32 = 0x0058;
const SLCHOST_PKT_LEN: u32 = 0x0060;
const SLCHOST_CONF_W0: u32 = 0x006C;
const SLCHOST_CONF_W7: u32 = 0x008C; // CONF28..CONF31 (0x8C..0x8F)
const SLCHOST_INT_CLR: u32 = 0x00D4;
const SLCHOST_FUNC1_INT_ENA: u32 = 0x00DC;
const SLCHOST_CMD53_END_ADDR: u32 = 0x1_F800;

const INT_RX_NEW_PACKET: u32 = 1 << 23;
const INTR_ESP_OPEN_DATA_PATH: u8 = 1 << 0; // ESP_OPEN_DATA_PATH=0, ESP_CLOSE=1, ESP_RESET=2
const PKT_LEN_MASK: u32 = 0x000F_FFFF;
const RPC_TLV_BUF_CAP: usize = 2560;

#[derive(Clone, Copy)]
pub enum C6Error {
    Host(SdHostError),
    NoResponse,
    NoIoFunctions(u32),
    Timeout,
    BadRca,
}

impl core::fmt::Debug for C6Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Host(e) => write!(f, "Host({:?})", e),
            Self::NoResponse => f.write_str("NoResponse"),
            Self::NoIoFunctions(r4) => write!(f, "NoIoFunctions(0x{:08X})", r4),
            Self::Timeout => f.write_str("Timeout"),
            Self::BadRca => f.write_str("BadRca"),
        }
    }
}

impl From<SdHostError> for C6Error {
    fn from(e: SdHostError) -> Self {
        Self::Host(e)
    }
}

#[derive(Clone, Copy)]
pub struct C6Info {
    pub rca: u16,
    pub num_funcs: u8,
    pub cccr_rev: u8,
    pub card_cap: u8,
    pub cis_ptr: u32,
    pub vendor_id: u16,
    pub device_id: u16,
}

#[derive(Clone, Copy)]
struct PendingWget {
    host: FsStr<48>,
    port: u16,
    url_path: FsStr<128>,
    dst_path: FsStr<96>,
}

#[derive(Clone, Copy)]
enum PendingWifiAction {
    Mac,
    Scan,
    Connect(WifiConnectRequest),
}

/// Máquina de estados no bloqueante para inicialización STA y comandos Wi-Fi (`C2-M05`).
enum WifiOp {
    Idle,
    InitWaitWifiInit { uid: u32, deadline_ms: u64 },
    InitWaitSetMode { uid: u32, deadline_ms: u64 },
    InitWaitStart { uid: u32, deadline_ms: u64 },
    InitWaitSetPs { uid: u32, deadline_ms: u64 },
    InitWaitGetMac { uid: u32, deadline_ms: u64 },
    InitDelayCountry { ready_ms: u64 },
    InitWaitGetCountry { uid: u32, deadline_ms: u64 },
    WaitMac { uid: u32, deadline_ms: u64 },
    ScanWaitStart { uid: u32, t_scan: u64, deadline_ms: u64 },
    ScanWaitDone { t_scan: u64, deadline_ms: u64 },
    ScanWaitApNum { uid: u32, deadline_ms: u64 },
    ScanWaitRecords { uid: u32, total: u32, deadline_ms: u64 },
    ConnectWaitDisconnect { req: WifiConnectRequest, uid: u32, deadline_ms: u64 },
    ConnectDelayAfterDisc { req: WifiConnectRequest, ready_ms: u64 },
    ConnectWaitSetConfig { uid: u32, deadline_ms: u64 },
    ConnectWaitStart { uid: u32, deadline_ms: u64 },
    ConnectWaitEvent { deadline_ms: u64 },
    WaitDisconnect { uid: u32, deadline_ms: u64 },
    WaitStatus { uid: u32, deadline_ms: u64 },
}

pub struct EspC6 {
    boot: Output<'static>,
    chip_pu: Output<'static>,
    info: Option<C6Info>,
    rx_got_bytes: u32,
    tx_sent_buffers: u32,
    tx_seq: u16,
    rpc_uid: u32,
    hosted_ready: bool,
    wifi_started: bool,
    sta_connected: bool,
    last_rx_ms: u64,
    rpc_tlv_buf: Box<[u8]>,
    rpc_tlv_len: usize,
    wifi_op: WifiOp,
    pending_wifi: Option<PendingWifiAction>,
    net: NetStack,
    pending_wget: Option<PendingWget>,
    connect_target: Option<WifiConnectRequest>,
    connect_retries_left: u8,
}

const WIFI_CONNECT_MAX_RETRIES: u8 = 3;
const WIFI_RETRY_DELAY_MS: u64 = 1200;

impl EspC6 {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        clk: GPIO11<'static>,
        cmd: GPIO6<'static>,
        d0: GPIO7<'static>,
        d1: GPIO8<'static>,
        d2: GPIO9<'static>,
        d3: GPIO10<'static>,
        boot: GPIO12<'static>,
        chip_pu: GPIO13<'static>,
        rxd0: GPIO47<'static>,
        txd0: GPIO48<'static>,
    ) -> Self {
        // Reservamos ownership exclusivo de los pines SDIO Slot 1 y UART0 del C6
        let _ = (clk, cmd, d0, d1, d2, d3, rxd0, txd0);

        let boot = Output::new(boot, Level::High, OutputConfig::default());
        let chip_pu = Output::new(chip_pu, Level::High, OutputConfig::default());
        Self {
            boot,
            chip_pu,
            info: None,
            rx_got_bytes: 0,
            tx_sent_buffers: 0,
            tx_seq: 0,
            rpc_uid: 0,
            wifi_started: false,
            hosted_ready: false,
            sta_connected: false,
            last_rx_ms: 0,
            rpc_tlv_buf: vec![0u8; RPC_TLV_BUF_CAP].into_boxed_slice(),
            rpc_tlv_len: 0,
            wifi_op: WifiOp::Idle,
            pending_wifi: None,
            net: NetStack::new(),
            pending_wget: None,
            connect_target: None,
            connect_retries_left: 0,
        }
    }

    fn hardware_reset(&mut self) {
        sdhost::disable_sdio_slot1_irq();
        self.info = None;
        sdhost::park_slot1_pins([PIN_CLK, PIN_CMD, PIN_D0, PIN_D1, PIN_D2, PIN_D3]);
        // BOOT (GPIO9 del C6) en HIGH = arranque normal desde flash (ESP-Hosted)
        self.boot.set_high();
        self.chip_pu.set_low();
        system::delay_ms(50);
        self.chip_pu.set_high();
        system::delay_ms(350);
        self.rx_got_bytes = 0;
        self.hosted_ready = false;
        self.tx_sent_buffers = 0;
        self.tx_seq = 0;
        self.rpc_uid = 0;
        self.wifi_started = false;
        self.sta_connected = false;
        self.last_rx_ms = 0;
        self.rpc_tlv_len = 0;
        self.connect_target = None;
        self.connect_retries_left = 0;
        self.wifi_op = WifiOp::Idle;
        self.pending_wifi = None;
        self.net.on_link_down();
    }

    fn read_cis_manfid(cis_ptr: u32) -> (u16, u16) {
        let mut ptr = cis_ptr;
        for _ in 0..16 {
            let Ok(code) = sdhost::sdio_rw_direct(C6_SLOT, false, 0, ptr, 0) else {
                break;
            };
            if code == 0xFF {
                break;
            }
            if code == 0x00 {
                ptr += 1;
                continue;
            }
            let Ok(link) = sdhost::sdio_rw_direct(C6_SLOT, false, 0, ptr + 1, 0) else {
                break;
            };
            if code == 0x20 && link >= 4 {
                let b0 = sdhost::sdio_rw_direct(C6_SLOT, false, 0, ptr + 2, 0).unwrap_or(0);
                let b1 = sdhost::sdio_rw_direct(C6_SLOT, false, 0, ptr + 3, 0).unwrap_or(0);
                let b2 = sdhost::sdio_rw_direct(C6_SLOT, false, 0, ptr + 4, 0).unwrap_or(0);
                let b3 = sdhost::sdio_rw_direct(C6_SLOT, false, 0, ptr + 5, 0).unwrap_or(0);
                return (u16::from_le_bytes([b0, b1]), u16::from_le_bytes([b2, b3]));
            }
            ptr += 2 + u32::from(link);
        }
        (0, 0)
    }

    fn init_sdio(&mut self) -> Result<C6Info, C6Error> {
        console::info!("c6", "Reseteando ESP32-C6 (BOOT=HIGH) e iniciando SDHOST Slot 1...");
        self.hardware_reset();

        sdhost::configure_slot1_pins(PIN_CLK, PIN_CMD, PIN_D0, PIN_D1, PIN_D2, PIN_D3);
        sdhost::init_slot(C6_SLOT)?;

        // 1) 80 clocks iniciales (CMD0 sin respuesta)
        let _ = sdhost::send_cmd(C6_SLOT, 0, 0, CMD_SEND_INIT);
        system::delay_ms(5);

        // 2) CMD5 (IO_SEND_OP_COND, respuesta R4 sin CRC) con reintentos mientras termina de bootear
        let t_boot = system::uptime_ms();
        let probe_r4 = loop {
            match sdhost::send_cmd(C6_SLOT, 5, 0, CMD_RESP_EXPECT) {
                Ok(r) => break r[0],
                Err(_) if system::uptime_ms().saturating_sub(t_boot) < 1500 => {
                    system::delay_ms(50);
                }
                Err(_) => return Err(C6Error::NoResponse),
            }
        };

        let num_funcs = ((probe_r4 >> 28) & 0x07) as u8;
        let ocr_avail = probe_r4 & 0x00FF_8000;
        if num_funcs == 0 || ocr_avail == 0 {
            return Err(C6Error::NoIoFunctions(probe_r4));
        }

        let target_ocr = if (ocr_avail & 0x0030_0000) != 0 {
            0x0030_0000 // 3.2 - 3.4 V
        } else {
            ocr_avail
        };

        let t0 = system::uptime_ms();
        let ready_r4 = loop {
            let r = sdhost::send_cmd(C6_SLOT, 5, target_ocr, CMD_RESP_EXPECT)?;
            if (r[0] & (1 << 31)) != 0 {
                break r[0];
            }
            if system::uptime_ms().saturating_sub(t0) > 1000 {
                return Err(C6Error::Timeout);
            }
            system::delay_ms(10);
        };
        console::info!(
            "c6",
            "CMD5 OK (R4=0x{:08X}, funcs={}, ready en {} ms)",
            ready_r4,
            num_funcs,
            system::uptime_ms().saturating_sub(t_boot),
        );

        // 3) CMD3 (RCA) + CMD7 (SELECT_CARD)
        let r3 = sdhost::send_cmd(C6_SLOT, 3, 0, CMD_RESP_EXPECT | CMD_CHECK_CRC)?;
        let rca = (r3[0] >> 16) as u16;
        if rca == 0 {
            return Err(C6Error::BadRca);
        }
        sdhost::send_cmd(
            C6_SLOT,
            7,
            u32::from(rca) << 16,
            CMD_RESP_EXPECT | CMD_CHECK_CRC | CMD_WAIT_PRVDATA,
        )?;

        // 4) Leer CCCR y CIS (Vendor/Device ID) en Función 0
        let cccr_rev = sdhost::sdio_rw_direct(C6_SLOT, false, 0, CCCR_SDIO_REV, 0)?;
        let card_cap = sdhost::sdio_rw_direct(C6_SLOT, false, 0, CCCR_CARD_CAP, 0)?;
        let cis0 = sdhost::sdio_rw_direct(C6_SLOT, false, 0, CCCR_CIS_PTR_0, 0)?;
        let cis1 = sdhost::sdio_rw_direct(C6_SLOT, false, 0, CCCR_CIS_PTR_0 + 1, 0)?;
        let cis2 = sdhost::sdio_rw_direct(C6_SLOT, false, 0, CCCR_CIS_PTR_0 + 2, 0)?;
        let cis_ptr = u32::from_le_bytes([cis0, cis1, cis2, 0]);
        let (vendor_id, device_id) = Self::read_cis_manfid(cis_ptr);

        // 5) Habilitar Función 1 (ESP32-C6 SLCHOST/FIFO) + interrupciones
        sdhost::sdio_rw_direct(C6_SLOT, true, 0, CCCR_IO_EN, 0x02)?;
        let t_fn = system::uptime_ms();
        loop {
            let rdy = sdhost::sdio_rw_direct(C6_SLOT, false, 0, CCCR_IO_RDY, 0)?;
            if (rdy & 0x02) != 0 {
                break;
            }
            if system::uptime_ms().saturating_sub(t_fn) > 500 {
                return Err(C6Error::Timeout);
            }
            system::delay_ms(5);
        }
        sdhost::sdio_rw_direct(C6_SLOT, true, 0, CCCR_INT_EN, 0x03)?;

        // 6) Bus SDIO 4-bit + bloque 512 B (F0 y F1) + reloj 10 MHz (div=2 sobre 40 MHz)
        let bus_if = sdhost::sdio_rw_direct(C6_SLOT, false, 0, CCCR_BUS_IF, 0)?;
        sdhost::sdio_rw_direct(C6_SLOT, true, 0, CCCR_BUS_IF, (bus_if & !0x03) | 0x82)?;
        sdhost::set_bus_width_4bit(C6_SLOT, true)?;

        sdhost::sdio_rw_direct(C6_SLOT, true, 0, CCCR_F0_BLKSIZE_0, 0x00)?;
        sdhost::sdio_rw_direct(C6_SLOT, true, 0, CCCR_F0_BLKSIZE_0 + 1, 0x02)?;
        sdhost::sdio_rw_direct(C6_SLOT, true, 0, FBR1_BLKSIZE_0, 0x00)?;
        sdhost::sdio_rw_direct(C6_SLOT, true, 0, FBR1_BLKSIZE_0 + 1, 0x02)?;

        sdhost::set_card_clock_div(C6_SLOT, 2)?;

        let info = C6Info {
            rca,
            num_funcs,
            cccr_rev,
            card_cap,
            cis_ptr,
            vendor_id,
            device_id,
        };
        self.info = Some(info);
        Ok(info)
    }

    fn open_data_path(&mut self) -> Result<(), C6Error> {
        if self.info.is_none() {
            return Err(C6Error::NoResponse);
        }
        sdhost::sdio_write_u32(C6_SLOT, 1, SLCHOST_INT_CLR, 0xFFFF_FFFF)?;
        sdhost::sdio_write_u32(C6_SLOT, 1, SLCHOST_FUNC1_INT_ENA, INT_RX_NEW_PACKET)?;
        sdhost::sdio_rw_direct(C6_SLOT, true, 1, SLCHOST_CONF_W7, INTR_ESP_OPEN_DATA_PATH)?;

        let t0 = system::uptime_ms();
        while system::uptime_ms().saturating_sub(t0) < 500 {
            let raw = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_INT_RAW)?;
            let pkt = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_PKT_LEN)?;
            let avail = pkt.wrapping_sub(self.rx_got_bytes) & PKT_LEN_MASK;
            if (raw & INT_RX_NEW_PACKET) != 0 || avail > 0 {
                self.poll_rx_packet();
                if self.hosted_ready {
                    sdhost::enable_sdio_slot1_irq();
                }
                return Ok(());
            }
            system::delay_ms(10);
        }

        console::warn!("c6", "Timeout esperando ESP_PRIV_EVENT_INIT");
        Ok(())
    }

    fn poll_rx_packet(&mut self) {
        if self.info.is_none() {
            console::warn!("c6", "ESP32-C6 no inicializado (ejecuta 'c6 init')");
            return;
        }
        let pkt = match sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_PKT_LEN) {
            Ok(v) => v,
            Err(e) => {
                console::warn!("c6", "Error leyendo PKT_LEN: {:?}", e);
                return;
            }
        };
        let avail = (pkt.wrapping_sub(self.rx_got_bytes) & PKT_LEN_MASK) as usize;
        if avail == 0 {
            console::info!("c6", "Cola RX vacia (pkt_len={})", pkt & PKT_LEN_MASK);
            return;
        }

        let mut buf = [0u8; 2048];
        let to_read = avail.min(buf.len());
        let addr = SLCHOST_CMD53_END_ADDR - (to_read as u32);
        if let Err(e) = sdhost::sdio_rw_extended(C6_SLOT, false, 1, addr, &mut buf, to_read) {
            console::warn!("c6", "Error en CMD53 RX ({} B @ 0x{:05X}): {:?}", to_read, addr, e);
            return;
        }
        self.rx_got_bytes = self.rx_got_bytes.wrapping_add(to_read as u32) & PKT_LEN_MASK;
        let _ = sdhost::sdio_write_u32(C6_SLOT, 1, SLCHOST_INT_CLR, INT_RX_NEW_PACKET);

        self.decode_frame(&buf[..to_read]);
    }

    fn decode_frame(&mut self, frame: &[u8]) {
        if frame.len() < 12 {
            console::warn!("c6", "Frame corto ({} B): {:02X?}", frame.len(), frame);
            return;
        }
        let if_type = frame[0] & 0x0F;
        let if_num = (frame[0] >> 4) & 0x0F;
        let flags = frame[1];
        let pay_len = u16::from_le_bytes([frame[2], frame[3]]) as usize;
        let offset = u16::from_le_bytes([frame[4], frame[5]]) as usize;
        let cksum = u16::from_le_bytes([frame[6], frame[7]]);
        let seq = u16::from_le_bytes([frame[8], frame[9]]);

        console::info!(
            "c6",
            "RX {} B | if={}({}) flags=0x{:02X} len={} off={} seq={} cksum=0x{:04X}",
            frame.len(),
            if_type_name(if_type),
            if_num,
            flags,
            pay_len,
            offset,
            seq,
            cksum,
        );

        let end = offset.saturating_add(pay_len).min(frame.len());
        if offset >= frame.len() || offset >= end {
            return;
        }
        let payload = &frame[offset..end];
        let show = payload.len().min(32);
        console::info!("c6", "  payload[..{}]: {:02X?}", show, &payload[..show]);

        // ESP_PRIV_IF (5): parsear esp_priv_event + TLVs de capacidades/chip
        if if_type == 5 && payload.len() >= 2 {
            let ev_type = payload[0];
            let ev_len = payload[1] as usize;
            let body_end = (2 + ev_len).min(payload.len());
            console::info!(
                "c6",
                "  PRIV event=0x{:02X} ({}) len={}",
                ev_type,
                if ev_type == 0x22 { "ESP_PRIV_EVENT_INIT" } else { "OTRO" },
                ev_len,
            );
            if ev_type == 0x22 {
                self.hosted_ready = true;
            }
            let mut pos = 2usize;
            while pos + 2 <= body_end {
                let tag = payload[pos];
                let tlen = payload[pos + 1] as usize;
                pos += 2;
                if pos + tlen > body_end {
                    break;
                }
                let val = &payload[pos..pos + tlen];
                pos += tlen;
                match tag {
                    0x11 => console::info!("c6", "    TLV CAPABILITY(0x11) = {:02X?}", val),
                    0x12 if !val.is_empty() => console::info!(
                        "c6",
                        "    TLV CHIP_ID(0x12)    = {} ({})",
                        val[0],
                        chip_id_name(val[0]),
                    ),
                    0x14 if !val.is_empty() => console::info!("c6", "    TLV RX_Q_SIZE(0x14)  = {}", val[0]),
                    0x15 if !val.is_empty() => console::info!("c6", "    TLV TX_Q_SIZE(0x15)  = {}", val[0]),
                    0x17 if val.len() >= 3 => console::info!(
                        "c6",
                        "    TLV FW_VERSION(0x17) = v{}.{}.{}",
                        val[0],
                        val[1],
                        val[2],
                    ),
                    _ => console::info!("c6", "    TLV tag=0x{:02X} len={} val={:02X?}", tag, tlen, val),
                }
            }
        }
    }

    fn next_uid(&mut self) -> u32 {
        self.rpc_uid = self.rpc_uid.wrapping_add(1).max(1);
        self.rpc_uid
    }

    fn wait_tx_token(&self) -> Result<(), C6Error> {
        let t0 = system::uptime_ms();
        loop {
            let tok_reg = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_TOKEN_RDATA)?;
            let tok = (tok_reg >> 16) & 0x0FFF;
            let free = tok.wrapping_sub(self.tx_sent_buffers) & 0x0FFF;
            if free >= 1 {
                return Ok(());
            }
            if system::uptime_ms().saturating_sub(t0) > 200 {
                return Err(C6Error::Timeout);
            }
            mmio::delay_us(200);
        }
    }

    /// Envía un mensaje Protobuf RPC envuelto en TLV `RPCRsp` + cabecera de 12 B (`ESP_SERIAL_IF = 3`).
    fn send_rpc_frame(&mut self, pb_bytes: &[u8]) -> Result<(), C6Error> {
        let ep = b"RPCRsp";
        let tlv_len = 1 + 2 + ep.len() + 1 + 2 + pb_bytes.len();
        let total_len = 12 + tlv_len;
        let mut frame = [0u8; 256];
        if total_len > frame.len() {
            return Err(C6Error::Host(SdHostError::InvalidLen));
        }

        // 1) Cabecera esp_payload_header (12 B)
        frame[0] = 3; // ESP_SERIAL_IF
        frame[1] = 0; // flags
        frame[2..4].copy_from_slice(&(tlv_len as u16).to_le_bytes());
        frame[4..6].copy_from_slice(&12u16.to_le_bytes());
        frame[6..8].copy_from_slice(&0u16.to_le_bytes()); // checksum OFF en SDIO
        frame[8..10].copy_from_slice(&self.tx_seq.to_le_bytes());

        // 2) Envoltorio TLV protocomm-pserial: [0x01][len]["RPCRsp"][0x02][len][pb]
        let mut p = 12usize;
        frame[p] = 0x01;
        p += 1;
        frame[p..p + 2].copy_from_slice(&(ep.len() as u16).to_le_bytes());
        p += 2;
        frame[p..p + ep.len()].copy_from_slice(ep);
        p += ep.len();
        frame[p] = 0x02;
        p += 1;
        frame[p..p + 2].copy_from_slice(&(pb_bytes.len() as u16).to_le_bytes());
        p += 2;
        frame[p..p + pb_bytes.len()].copy_from_slice(pb_bytes);

        // 3) Control de flujo TX vía TOKEN1 (SLCHOST 0x44)
        self.wait_tx_token()?;

        let addr = SLCHOST_CMD53_END_ADDR - (total_len as u32);
        sdhost::sdio_rw_extended(C6_SLOT, true, 1, addr, &mut frame, total_len)?;
        self.tx_sent_buffers = self.tx_sent_buffers.wrapping_add(1) & 0x0FFF;
        self.tx_seq = self.tx_seq.wrapping_add(1);
        Ok(())
    }

    /// Envía una trama Ethernet II cruda al ESP32-C6 por `ESP_STA_IF` (`if_type = 1`).
    fn send_eth_frame(&mut self, eth: &[u8]) -> Result<(), C6Error> {
        let total_len = 12 + eth.len();
        let mut frame = [0u8; 516];
        if total_len > frame.len() {
            return Err(C6Error::Host(SdHostError::InvalidLen));
        }

        frame[0] = 1; // ESP_STA_IF
        frame[1] = 0; // flags
        frame[2..4].copy_from_slice(&(eth.len() as u16).to_le_bytes());
        frame[4..6].copy_from_slice(&12u16.to_le_bytes());
        frame[6..8].copy_from_slice(&0u16.to_le_bytes());
        frame[8..10].copy_from_slice(&self.tx_seq.to_le_bytes());
        frame[12..total_len].copy_from_slice(eth);

        self.wait_tx_token()?;

        let addr = SLCHOST_CMD53_END_ADDR - (total_len as u32);
        sdhost::sdio_rw_extended(C6_SLOT, true, 1, addr, &mut frame, total_len)?;
        self.tx_sent_buffers = self.tx_sent_buffers.wrapping_add(1) & 0x0FFF;
        self.tx_seq = self.tx_seq.wrapping_add(1);
        Ok(())
    }

    fn flush_tx(&mut self, tx: &TxQueue) {
        for i in 0..tx.len() {
            if let Err(e) = self.send_eth_frame(tx.frame(i)) {
                console::warn!("net", "Error enviando frame Ethernet al C6: {:?}", e);
            }
        }
    }

    fn handle_async_event(&mut self, msg_id: u32, payload: &[u8]) {
        log_async_event(msg_id, payload);
        match msg_id {
            c6_proto::RPC_EVENT_STA_CONNECTED => {
                self.sta_connected = true;
                let mut tx = TxQueue::new();
                self.net.on_link_up(system::uptime_ms(), &mut tx);
                self.flush_tx(&tx);
            }
            c6_proto::RPC_EVENT_STA_DISCONNECTED => {
                self.sta_connected = false;
                self.net.on_link_down();
            }
            _ => {}
        }
    }

    /// Drena paquetes pendientes del C6 sin busy-waits (`Event::SdioIrq` o fallback activo).
    fn drain_rx(&mut self) {
        if !self.hosted_ready {
            return;
        }
        let mut rx_buf = [0u8; 4096];
        let mut drained = false;
        for _ in 0..16 {
            let Ok(pkt) = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_PKT_LEN) else {
                break;
            };
            let avail = (pkt.wrapping_sub(self.rx_got_bytes) & PKT_LEN_MASK) as usize;
            if avail == 0 {
                if !drained {
                    let _ = sdhost::sdio_write_u32(C6_SLOT, 1, SLCHOST_INT_CLR, INT_RX_NEW_PACKET);
                }
                break;
            }
            drained = true;

            let to_read = avail.min(rx_buf.len());
            let addr = SLCHOST_CMD53_END_ADDR - (to_read as u32);
            if sdhost::sdio_rw_extended(C6_SLOT, false, 1, addr, &mut rx_buf, to_read).is_err() {
                break;
            }
            self.rx_got_bytes = self.rx_got_bytes.wrapping_add(to_read as u32) & PKT_LEN_MASK;
            let _ = sdhost::sdio_write_u32(C6_SLOT, 1, SLCHOST_INT_CLR, INT_RX_NEW_PACKET);

            let now = system::uptime_ms();
            self.last_rx_ms = now;
            let mut pos = 0usize;
            while pos + 12 <= to_read {
                let if_type = rx_buf[pos] & 0x0F;
                let flags = rx_buf[pos + 1];
                let pay_len = u16::from_le_bytes([rx_buf[pos + 2], rx_buf[pos + 3]]) as usize;
                let offset = u16::from_le_bytes([rx_buf[pos + 4], rx_buf[pos + 5]]) as usize;
                if offset < 12 || pos + offset + pay_len > to_read {
                    break;
                }
                let frag = &rx_buf[pos + offset..pos + offset + pay_len];
                pos += offset + pay_len;

                match if_type {
                    1 => {
                        let mut tx = TxQueue::new();
                        self.net.on_rx_eth(frag, now, &mut tx);
                        self.flush_tx(&tx);
                    }
                    3 => {
                        let room = self.rpc_tlv_buf.len().saturating_sub(self.rpc_tlv_len);
                        let take = frag.len().min(room);
                        self.rpc_tlv_buf[self.rpc_tlv_len..self.rpc_tlv_len + take]
                            .copy_from_slice(&frag[..take]);
                        self.rpc_tlv_len += take;

                        if (flags & 0x01) != 0 {
                            continue; // MORE_FRAGMENT: acumular hasta último fragmento
                        }

                        let tlv_len = self.rpc_tlv_len;
                        self.rpc_tlv_len = 0;
                        let mut pb_copy = [0u8; RPC_TLV_BUF_CAP];
                        let pb = strip_serial_tlv(&self.rpc_tlv_buf[..tlv_len])
                            .unwrap_or(&self.rpc_tlv_buf[..tlv_len]);
                        let pb_len = pb.len().min(pb_copy.len());
                        pb_copy[..pb_len].copy_from_slice(&pb[..pb_len]);
                        if let Some(env) = c6_proto::decode_rpc_envelope(&pb_copy[..pb_len]) {
                            self.handle_rpc_envelope(&env, now);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Timers de red (DHCP/ARP/DNS/TCP) + timeouts de la máquina de estados Wi-Fi (sin polling idle).
    fn poll_timers(&mut self) {
        if !self.hosted_ready {
            return;
        }
        let now = system::uptime_ms();
        self.step_wifi_op_timers(now);

        // Respaldo de seguridad solo si hay operación activa y no llegó IRQ en >= 200 ms
        let busy = self.net.has_active_transfer() || !matches!(self.wifi_op, WifiOp::Idle);
        if busy && now.saturating_sub(self.last_rx_ms) >= 200 {
            self.last_rx_ms = now;
            self.drain_rx();
            sdhost::enable_sdio_slot1_irq();
        }

        let mut tx = TxQueue::new();
        self.net.poll(now, &mut tx);
        self.flush_tx(&tx);
    }

    fn emit_wget_fs_action(&mut self, bus: &mut EventBus) {
        if let Some(action) = self.net.take_wget_fs_action() {
            match action {
                WgetFsAction::Chunk {
                    offset,
                    len,
                    is_final,
                } => {
                    bus.emit(Event::Fs(Box::new(FsCommand::StreamChunk {
                        offset,
                        len,
                        is_final,
                    })));
                }
                WgetFsAction::Abort => {
                    crate::kernel::runtime::net::finish_http(false, 0);
                    bus.emit(Event::Fs(Box::new(FsCommand::StreamAbort)));
                }
            }
        }
        if let Some(dt) = self.net.take_pending_rtc_set() {
            bus.emit(Event::Rtc(RtcCommand::Set(dt)));
        }
    }

    // --- Máquina de estados Wi-Fi no bloqueante (C2-M05) ---

    fn fail_wifi_init(&mut self, msg: &str) {
        console::warn!("wifi", "{}", msg);
        self.wifi_op = WifiOp::Idle;
        self.pending_wifi = None;
    }

    fn finish_wifi_init(&mut self) {
        self.wifi_started = true;
        self.wifi_op = WifiOp::Idle;
        if let Some(action) = self.pending_wifi.take() {
            self.dispatch_wifi_action(action);
        }
    }

    fn start_wifi_command(&mut self, action: PendingWifiAction) {
        if !self.hosted_ready {
            console::warn!("wifi", "ESP32-C6 no listo (ejecuta 'c6 init' primero)");
            return;
        }
        if !matches!(self.wifi_op, WifiOp::Idle) {
            console::warn!("wifi", "Operacion Wi-Fi ya en curso, espera a que termine");
            return;
        }
        if !self.wifi_started {
            self.pending_wifi = Some(action);
            self.start_wifi_sta_init();
        } else {
            self.dispatch_wifi_action(action);
        }
    }

    fn start_wifi_sta_init(&mut self) {
        let mut req = [0u8; 160];
        let uid = self.next_uid();
        let n = c6_proto::encode_wifi_init(&mut req, uid);
        if let Err(e) = self.send_rpc_frame(&req[..n]) {
            console::warn!("wifi", "Error enviando WifiInit: {:?}", e);
            self.pending_wifi = None;
            return;
        }
        self.wifi_op = WifiOp::InitWaitWifiInit {
            uid,
            deadline_ms: system::uptime_ms() + 2000,
        };
    }

    fn dispatch_wifi_action(&mut self, action: PendingWifiAction) {
        let now = system::uptime_ms();
        match action {
            PendingWifiAction::Mac => {
                let mut req = [0u8; 32];
                let uid = self.next_uid();
                let n = c6_proto::encode_get_mac(&mut req, uid, c6_proto::WIFI_IF_STA);
                match self.send_rpc_frame(&req[..n]) {
                    Ok(()) => {
                        self.wifi_op = WifiOp::WaitMac {
                            uid,
                            deadline_ms: now + 2000,
                        };
                    }
                    Err(e) => console::warn!("wifi", "Error pidiendo MAC: {:?}", e),
                }
            }
            PendingWifiAction::Scan => {
                console::info!("wifi", "Escaneando redes Wi-Fi...");
                let mut req = [0u8; 64];
                let uid = self.next_uid();
                let n = c6_proto::encode_scan_start(&mut req, uid, false);
                match self.send_rpc_frame(&req[..n]) {
                    Ok(()) => {
                        self.wifi_op = WifiOp::ScanWaitStart {
                            uid,
                            t_scan: now,
                            deadline_ms: now + 3000,
                        };
                    }
                    Err(e) => console::warn!("wifi", "Error iniciando escaneo: {:?}", e),
                }
            }
            PendingWifiAction::Connect(creq) => {
                if self.sta_connected {
                    let mut req = [0u8; 32];
                    let uid = self.next_uid();
                    let n = c6_proto::encode_rpc_req(
                        &mut req,
                        c6_proto::RPC_REQ_WIFI_DISCONNECT,
                        uid,
                        &[],
                    );
                    match self.send_rpc_frame(&req[..n]) {
                        Ok(()) => {
                            self.wifi_op = WifiOp::ConnectWaitDisconnect {
                                req: creq,
                                uid,
                                deadline_ms: now + 2000,
                            };
                        }
                        Err(e) => console::warn!("wifi", "Error desconectando antes de reconectar: {:?}", e),
                    }
                } else {
                    self.begin_wifi_connect(creq);
                }
            }
        }
    }

    fn schedule_wifi_retry(&mut self, now: u64, reason: &str) {
        if let Some(req) = self.connect_target {
            if self.connect_retries_left > 0 {
                let attempt = (WIFI_CONNECT_MAX_RETRIES - self.connect_retries_left) + 2;
                self.connect_retries_left -= 1;
                console::warn!(
                    "wifi",
                    "{} — reintentando '{}' (intento {}/{}) en {} ms...",
                    reason,
                    req.ssid.as_str(),
                    attempt,
                    WIFI_CONNECT_MAX_RETRIES + 1,
                    WIFI_RETRY_DELAY_MS,
                );
                self.wifi_op = WifiOp::ConnectDelayAfterDisc {
                    req,
                    ready_ms: now + WIFI_RETRY_DELAY_MS,
                };
                return;
            }
            self.connect_target = None;
        }
        console::warn!("wifi", "{}", reason);
    }

    fn begin_wifi_connect(&mut self, creq: WifiConnectRequest) {
        console::info!("wifi", "Conectando a '{}'...", creq.ssid.as_str());
        let mut req = [0u8; 192];
        let uid = self.next_uid();
        let n = c6_proto::encode_set_sta_config(&mut req, uid, creq.ssid.as_str(), creq.pwd.as_str());
        match self.send_rpc_frame(&req[..n]) {
            Ok(()) => {
                self.wifi_op = WifiOp::ConnectWaitSetConfig {
                    uid,
                    deadline_ms: system::uptime_ms() + 2000,
                };
            }
            Err(e) => {
                console::warn!("wifi", "Error enviando WifiSetConfig: {:?}", e);
                self.schedule_wifi_retry(system::uptime_ms(), "Error enviando WifiSetConfig");
            }
        }
    }

    fn wifi_status(&mut self) {
        if !self.wifi_started {
            console::info!("wifi", "Wi-Fi no iniciado (usa 'wifi scan' o 'wifi -ssid:... -pwd:...')");
            return;
        }
        if !matches!(self.wifi_op, WifiOp::Idle) {
            console::warn!("wifi", "Operacion Wi-Fi ya en curso, espera a que termine");
            return;
        }
        let mut req = [0u8; 32];
        let uid = self.next_uid();
        let n = c6_proto::encode_rpc_req(&mut req, c6_proto::RPC_REQ_WIFI_STA_GET_AP_INFO, uid, &[]);
        match self.send_rpc_frame(&req[..n]) {
            Ok(()) => {
                self.wifi_op = WifiOp::WaitStatus {
                    uid,
                    deadline_ms: system::uptime_ms() + 2000,
                };
            }
            Err(e) => console::warn!("wifi", "Error consultando estado Wi-Fi: {:?}", e),
        }
    }

    fn wifi_disconnect(&mut self) {
        self.connect_target = None;
        self.connect_retries_left = 0;
        if !self.wifi_started {
            console::info!("wifi", "Wi-Fi no iniciado");
            return;
        }
        if !matches!(self.wifi_op, WifiOp::Idle) {
            console::warn!("wifi", "Operacion Wi-Fi ya en curso, espera a que termine");
            return;
        }
        let mut req = [0u8; 32];
        let uid = self.next_uid();
        let n = c6_proto::encode_rpc_req(&mut req, c6_proto::RPC_REQ_WIFI_DISCONNECT, uid, &[]);
        match self.send_rpc_frame(&req[..n]) {
            Ok(()) => {
                self.wifi_op = WifiOp::WaitDisconnect {
                    uid,
                    deadline_ms: system::uptime_ms() + 2000,
                };
            }
            Err(e) => console::warn!("wifi", "Error desconectando Wi-Fi: {:?}", e),
        }
    }

    fn step_wifi_op_timers(&mut self, now: u64) {
        let op = core::mem::replace(&mut self.wifi_op, WifiOp::Idle);
        match op {
            WifiOp::Idle => {}
            WifiOp::InitDelayCountry { ready_ms } => {
                if now >= ready_ms {
                    let mut req = [0u8; 32];
                    let uid = self.next_uid();
                    let n = c6_proto::encode_rpc_req(
                        &mut req,
                        c6_proto::RPC_REQ_WIFI_GET_COUNTRY,
                        uid,
                        &[],
                    );
                    if self.send_rpc_frame(&req[..n]).is_ok() {
                        self.wifi_op = WifiOp::InitWaitGetCountry {
                            uid,
                            deadline_ms: now + 1500,
                        };
                    } else {
                        console::info!("wifi", "Subsistema Wi-Fi STA iniciado en ESP32-C6");
                        self.finish_wifi_init();
                    }
                } else {
                    self.wifi_op = WifiOp::InitDelayCountry { ready_ms };
                }
            }
            WifiOp::ConnectDelayAfterDisc { req, ready_ms } => {
                if now >= ready_ms {
                    self.begin_wifi_connect(req);
                } else {
                    self.wifi_op = WifiOp::ConnectDelayAfterDisc { req, ready_ms };
                }
            }
            WifiOp::InitWaitGetCountry { uid, deadline_ms } => {
                if now >= deadline_ms {
                    console::info!("wifi", "Subsistema Wi-Fi STA iniciado en ESP32-C6");
                    self.finish_wifi_init();
                } else {
                    self.wifi_op = WifiOp::InitWaitGetCountry { uid, deadline_ms };
                }
            }
            WifiOp::InitWaitSetPs { uid, deadline_ms } => {
                if now >= deadline_ms {
                    self.advance_after_set_ps(now);
                } else {
                    self.wifi_op = WifiOp::InitWaitSetPs { uid, deadline_ms };
                }
            }
            WifiOp::InitWaitGetMac { uid, deadline_ms } => {
                if now >= deadline_ms {
                    self.wifi_op = WifiOp::InitDelayCountry {
                        ready_ms: now + 150,
                    };
                } else {
                    self.wifi_op = WifiOp::InitWaitGetMac { uid, deadline_ms };
                }
            }
            WifiOp::InitWaitWifiInit { uid, deadline_ms } => {
                if now >= deadline_ms {
                    self.fail_wifi_init("Timeout iniciando Wi-Fi (WifiInit)");
                } else {
                    self.wifi_op = WifiOp::InitWaitWifiInit { uid, deadline_ms };
                }
            }
            WifiOp::InitWaitSetMode { uid, deadline_ms } => {
                if now >= deadline_ms {
                    self.fail_wifi_init("Timeout configurando modo STA");
                } else {
                    self.wifi_op = WifiOp::InitWaitSetMode { uid, deadline_ms };
                }
            }
            WifiOp::InitWaitStart { uid, deadline_ms } => {
                if now >= deadline_ms {
                    self.fail_wifi_init("Timeout arrancando Wi-Fi STA");
                } else {
                    self.wifi_op = WifiOp::InitWaitStart { uid, deadline_ms };
                }
            }
            WifiOp::WaitMac { uid, deadline_ms } => {
                if now >= deadline_ms {
                    console::warn!("wifi", "Timeout pidiendo MAC STA");
                } else {
                    self.wifi_op = WifiOp::WaitMac { uid, deadline_ms };
                }
            }
            WifiOp::ScanWaitStart { uid, t_scan, deadline_ms } => {
                if now >= deadline_ms {
                    console::warn!("wifi", "Timeout iniciando escaneo Wi-Fi");
                } else {
                    self.wifi_op = WifiOp::ScanWaitStart { uid, t_scan, deadline_ms };
                }
            }
            WifiOp::ScanWaitDone { t_scan, deadline_ms } => {
                if now >= deadline_ms {
                    console::warn!("wifi", "Timeout esperando fin de escaneo Wi-Fi");
                } else {
                    self.wifi_op = WifiOp::ScanWaitDone { t_scan, deadline_ms };
                }
            }
            WifiOp::ScanWaitApNum { uid, deadline_ms } => {
                if now >= deadline_ms {
                    console::warn!("wifi", "Timeout consultando cantidad de APs");
                } else {
                    self.wifi_op = WifiOp::ScanWaitApNum { uid, deadline_ms };
                }
            }
            WifiOp::ScanWaitRecords { uid, total, deadline_ms } => {
                if now >= deadline_ms {
                    console::warn!("wifi", "Timeout leyendo lista de redes Wi-Fi");
                } else {
                    self.wifi_op = WifiOp::ScanWaitRecords { uid, total, deadline_ms };
                }
            }
            WifiOp::ConnectWaitDisconnect { req, uid, deadline_ms } => {
                if now >= deadline_ms {
                    self.begin_wifi_connect(req);
                } else {
                    self.wifi_op = WifiOp::ConnectWaitDisconnect { req, uid, deadline_ms };
                }
            }
            WifiOp::ConnectWaitSetConfig { uid, deadline_ms } => {
                if now >= deadline_ms {
                    self.schedule_wifi_retry(now, "Timeout en WifiSetConfig");
                } else {
                    self.wifi_op = WifiOp::ConnectWaitSetConfig { uid, deadline_ms };
                }
            }
            WifiOp::ConnectWaitStart { uid, deadline_ms } => {
                if now >= deadline_ms {
                    self.schedule_wifi_retry(now, "Timeout en WifiConnect");
                } else {
                    self.wifi_op = WifiOp::ConnectWaitStart { uid, deadline_ms };
                }
            }
            WifiOp::ConnectWaitEvent { deadline_ms } => {
                if now >= deadline_ms {
                    self.schedule_wifi_retry(now, "Sin confirmacion de asociacion Wi-Fi (timeout)");
                } else {
                    self.wifi_op = WifiOp::ConnectWaitEvent { deadline_ms };
                }
            }
            WifiOp::WaitDisconnect { uid, deadline_ms } => {
                if now >= deadline_ms {
                    console::warn!("wifi", "Timeout desconectando Wi-Fi");
                } else {
                    self.wifi_op = WifiOp::WaitDisconnect { uid, deadline_ms };
                }
            }
            WifiOp::WaitStatus { uid, deadline_ms } => {
                if now >= deadline_ms {
                    console::warn!("wifi", "Timeout consultando estado Wi-Fi");
                } else {
                    self.wifi_op = WifiOp::WaitStatus { uid, deadline_ms };
                }
            }
        }
    }

    fn advance_after_set_ps(&mut self, now: u64) {
        if !self.net.has_mac() {
            let mut req = [0u8; 32];
            let uid = self.next_uid();
            let n = c6_proto::encode_get_mac(&mut req, uid, c6_proto::WIFI_IF_STA);
            if self.send_rpc_frame(&req[..n]).is_ok() {
                self.wifi_op = WifiOp::InitWaitGetMac {
                    uid,
                    deadline_ms: now + 1500,
                };
                return;
            }
        }
        if self.sta_connected && !self.net.is_bound() {
            let mut tx = TxQueue::new();
            self.net.on_link_up(now, &mut tx);
            self.flush_tx(&tx);
        }
        self.wifi_op = WifiOp::InitDelayCountry {
            ready_ms: now + 150,
        };
    }

    fn handle_rpc_envelope(&mut self, env: &RpcEnvelope<'_>, now: u64) {
        if env.msg_type == c6_proto::RPC_TYPE_EVENT {
            if env.msg_id == c6_proto::RPC_EVENT_STA_SCAN_DONE {
                if let WifiOp::ScanWaitDone { t_scan, .. } = self.wifi_op {
                    self.wifi_op = WifiOp::Idle;
                    let (st, ev_num, scan_id) = c6_proto::decode_event_scan_done(env.payload);
                    console::info!(
                        "wifi",
                        "Escaneo finalizado en {} ms (status={}, aps={}, id={})",
                        now.saturating_sub(t_scan),
                        st,
                        ev_num,
                        scan_id,
                    );
                    let mut req = [0u8; 32];
                    let uid = self.next_uid();
                    let n = c6_proto::encode_rpc_req(
                        &mut req,
                        c6_proto::RPC_REQ_WIFI_SCAN_GET_AP_NUM,
                        uid,
                        &[],
                    );
                    match self.send_rpc_frame(&req[..n]) {
                        Ok(()) => {
                            self.wifi_op = WifiOp::ScanWaitApNum {
                                uid,
                                deadline_ms: now + 2000,
                            };
                        }
                        Err(e) => console::warn!("wifi", "Error consultando cantidad de APs: {:?}", e),
                    }
                    return;
                }
            }

            self.handle_async_event(env.msg_id, env.payload);

            if matches!(self.wifi_op, WifiOp::ConnectWaitEvent { .. }) {
                if env.msg_id == c6_proto::RPC_EVENT_STA_CONNECTED {
                    self.wifi_op = WifiOp::Idle;
                    self.connect_target = None;
                    self.connect_retries_left = 0;
                } else if env.msg_id == c6_proto::RPC_EVENT_STA_DISCONNECTED {
                    self.wifi_op = WifiOp::Idle;
                    self.schedule_wifi_retry(now, "Asociacion Wi-Fi fallida/desconectada");
                }
            }
            return;
        }

        if env.msg_type != c6_proto::RPC_TYPE_RESP {
            return;
        }

        let op = core::mem::replace(&mut self.wifi_op, WifiOp::Idle);
        let uid_match = |want: u32| want == 0 || env.uid == 0 || env.uid == want;

        match op {
            WifiOp::InitWaitWifiInit { uid, .. }
                if env.msg_id == c6_proto::RPC_RESP_WIFI_INIT && uid_match(uid) =>
            {
                let rc = c6_proto::decode_resp_field1(env.payload);
                if rc != 0 {
                    console::warn!("wifi", "WifiInit fallo (rc={})", rc);
                    self.pending_wifi = None;
                    return;
                }
                let mut req = [0u8; 32];
                let next_uid = self.next_uid();
                let n = c6_proto::encode_set_wifi_mode(&mut req, next_uid, c6_proto::WIFI_MODE_STA);
                match self.send_rpc_frame(&req[..n]) {
                    Ok(()) => {
                        self.wifi_op = WifiOp::InitWaitSetMode {
                            uid: next_uid,
                            deadline_ms: now + 2000,
                        };
                    }
                    Err(e) => {
                        console::warn!("wifi", "Error enviando SetWifiMode: {:?}", e);
                        self.pending_wifi = None;
                    }
                }
            }
            WifiOp::InitWaitSetMode { uid, .. }
                if env.msg_id == c6_proto::RPC_RESP_SET_WIFI_MODE && uid_match(uid) =>
            {
                let rc = c6_proto::decode_resp_field1(env.payload);
                if rc != 0 {
                    console::warn!("wifi", "SetWifiMode(STA) fallo (rc={})", rc);
                    self.pending_wifi = None;
                    return;
                }
                let mut req = [0u8; 32];
                let next_uid = self.next_uid();
                let n = c6_proto::encode_rpc_req(&mut req, c6_proto::RPC_REQ_WIFI_START, next_uid, &[]);
                match self.send_rpc_frame(&req[..n]) {
                    Ok(()) => {
                        self.wifi_op = WifiOp::InitWaitStart {
                            uid: next_uid,
                            deadline_ms: now + 2000,
                        };
                    }
                    Err(e) => {
                        console::warn!("wifi", "Error enviando WifiStart: {:?}", e);
                        self.pending_wifi = None;
                    }
                }
            }
            WifiOp::InitWaitStart { uid, .. }
                if env.msg_id == c6_proto::RPC_RESP_WIFI_START && uid_match(uid) =>
            {
                let rc = c6_proto::decode_resp_field1(env.payload);
                if rc != 0 {
                    console::warn!("wifi", "WifiStart fallo (rc={})", rc);
                    self.pending_wifi = None;
                    return;
                }
                let mut req = [0u8; 32];
                let next_uid = self.next_uid();
                let n = c6_proto::encode_set_ps(&mut req, next_uid, c6_proto::WIFI_PS_NONE);
                if self.send_rpc_frame(&req[..n]).is_ok() {
                    self.wifi_op = WifiOp::InitWaitSetPs {
                        uid: next_uid,
                        deadline_ms: now + 1500,
                    };
                } else {
                    self.advance_after_set_ps(now);
                }
            }
            WifiOp::InitWaitSetPs { uid, .. }
                if env.msg_id == c6_proto::RPC_RESP_WIFI_SET_PS && uid_match(uid) =>
            {
                let rc = c6_proto::decode_resp_field1(env.payload);
                if rc != 0 {
                    console::warn!("wifi", "WifiSetPs(NONE) devolvio rc={}", rc);
                }
                self.advance_after_set_ps(now);
            }
            WifiOp::InitWaitGetMac { uid, .. }
                if env.msg_id == c6_proto::RPC_RESP_GET_MAC && uid_match(uid) =>
            {
                let (rc, mac, len) = c6_proto::decode_get_mac(env.payload);
                if rc == 0 && len == 6 {
                    let mut m = [0u8; 6];
                    m.copy_from_slice(&mac[..6]);
                    self.net.set_mac(m);
                }
                if self.sta_connected && !self.net.is_bound() {
                    let mut tx = TxQueue::new();
                    self.net.on_link_up(now, &mut tx);
                    self.flush_tx(&tx);
                }
                self.wifi_op = WifiOp::InitDelayCountry {
                    ready_ms: now + 150,
                };
            }
            WifiOp::InitWaitGetCountry { uid, .. }
                if env.msg_id == c6_proto::RPC_RESP_WIFI_GET_COUNTRY && uid_match(uid) =>
            {
                let (rc, cc, schan, nchan, tx_pwr) = c6_proto::decode_country(env.payload);
                let cc_len = cc.iter().position(|&b| b == 0).unwrap_or(2).min(2);
                let cc_str = core::str::from_utf8(&cc[..cc_len]).unwrap_or("??");
                console::info!(
                    "wifi",
                    "Subsistema Wi-Fi STA iniciado en ESP32-C6 (rc={} pais='{}' ch={}..{} tx={} dBm)",
                    rc,
                    cc_str,
                    schan,
                    schan.saturating_add(nchan).saturating_sub(1),
                    tx_pwr,
                );
                self.finish_wifi_init();
            }
            WifiOp::WaitMac { uid, .. }
                if env.msg_id == c6_proto::RPC_RESP_GET_MAC && uid_match(uid) =>
            {
                let (rc, mac, len) = c6_proto::decode_get_mac(env.payload);
                if rc != 0 {
                    console::warn!("wifi", "GetMac fallo (rc={})", rc);
                } else if len == 6 {
                    console::info!(
                        "wifi",
                        "MAC STA ESP32-C6: {:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
                        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5],
                    );
                } else {
                    let s = core::str::from_utf8(&mac[..len]).unwrap_or("?");
                    console::info!("wifi", "MAC STA ESP32-C6: {}", s.trim_end_matches('\0'));
                }
            }
            WifiOp::ScanWaitStart { uid, t_scan, .. }
                if env.msg_id == c6_proto::RPC_RESP_WIFI_SCAN_START && uid_match(uid) =>
            {
                let rc = c6_proto::decode_resp_field1(env.payload);
                if rc != 0 {
                    console::warn!("wifi", "ScanStart devolvio error rc={}", rc);
                } else {
                    self.wifi_op = WifiOp::ScanWaitDone {
                        t_scan,
                        deadline_ms: now + 10_000,
                    };
                }
            }
            WifiOp::ScanWaitApNum { uid, .. }
                if env.msg_id == c6_proto::RPC_RESP_WIFI_SCAN_GET_AP_NUM && uid_match(uid) =>
            {
                let (rc, total) = c6_proto::decode_scan_ap_num(env.payload);
                if rc != 0 {
                    console::warn!("wifi", "ScanGetApNum error rc={}", rc);
                } else if total == 0 {
                    console::info!("wifi", "No se detectaron redes Wi-Fi cercanas");
                } else {
                    let want = total.min(16);
                    let mut req = [0u8; 32];
                    let next_uid = self.next_uid();
                    let n = c6_proto::encode_scan_get_records(&mut req, next_uid, want);
                    match self.send_rpc_frame(&req[..n]) {
                        Ok(()) => {
                            self.wifi_op = WifiOp::ScanWaitRecords {
                                uid: next_uid,
                                total,
                                deadline_ms: now + 3000,
                            };
                        }
                        Err(e) => console::warn!("wifi", "Error pidiendo lista de redes: {:?}", e),
                    }
                }
            }
            WifiOp::ScanWaitRecords { uid, total, .. }
                if env.msg_id == c6_proto::RPC_RESP_WIFI_SCAN_GET_AP_RECORDS && uid_match(uid) =>
            {
                let mut aps = [ApRecord::empty(); 16];
                let (rc, count) = c6_proto::decode_scan_records(env.payload, &mut aps);
                if rc != 0 {
                    console::warn!("wifi", "ScanGetApRecords error rc={}", rc);
                    return;
                }
                aps[..count].sort_unstable_by_key(|a| a.rssi);
                console::info!(
                    "wifi",
                    "Redes detectadas: {} (mostrando {}, menor -> mayor senal):",
                    total,
                    count,
                );
                console::info!("wifi", "  #   RSSI   SENAL   CH  SEGUR   SSID");
                for (i, ap) in aps[..count].iter().enumerate() {
                    let ssid = if ap.ssid_len == 0 { "<oculta>" } else { ap.ssid_str() };
                    console::info!(
                        "wifi",
                        "  {:>2}  {:>3} dBm {}  {:02}  {:<6}  {}",
                        i + 1,
                        ap.rssi,
                        rssi_bars(ap.rssi),
                        ap.channel,
                        c6_proto::authmode_name(ap.authmode),
                        ssid,
                    );
                }
            }
            WifiOp::ConnectWaitDisconnect { req, uid, .. }
                if env.msg_id == c6_proto::RPC_RESP_WIFI_DISCONNECT && uid_match(uid) =>
            {
                let rc = c6_proto::decode_resp_field1(env.payload);
                console::info!("wifi", "Desconexion solicitada (rc={})", rc);
                self.wifi_op = WifiOp::ConnectDelayAfterDisc {
                    req,
                    ready_ms: now + 150,
                };
            }
            WifiOp::ConnectWaitSetConfig { uid, .. }
                if env.msg_id == c6_proto::RPC_RESP_WIFI_SET_CONFIG && uid_match(uid) =>
            {
                let rc = c6_proto::decode_resp_field1(env.payload);
                if rc != 0 {
                    console::warn!("wifi", "WifiSetConfig rechazo config (rc={})", rc);
                    self.schedule_wifi_retry(now, "WifiSetConfig rechazo config");
                    return;
                }
                let mut req = [0u8; 32];
                let next_uid = self.next_uid();
                let n = c6_proto::encode_rpc_req(&mut req, c6_proto::RPC_REQ_WIFI_CONNECT, next_uid, &[]);
                match self.send_rpc_frame(&req[..n]) {
                    Ok(()) => {
                        self.wifi_op = WifiOp::ConnectWaitStart {
                            uid: next_uid,
                            deadline_ms: now + 3000,
                        };
                    }
                    Err(e) => console::warn!("wifi", "Error enviando WifiConnect: {:?}", e),
                }
            }
            WifiOp::ConnectWaitStart { uid, .. }
                if env.msg_id == c6_proto::RPC_RESP_WIFI_CONNECT && uid_match(uid) =>
            {
                let rc = c6_proto::decode_resp_field1(env.payload);
                if rc != 0 {
                    console::warn!("wifi", "WifiConnect devolvio error rc={}", rc);
                    self.schedule_wifi_retry(now, "WifiConnect devolvio error");
                } else {
                    self.wifi_op = WifiOp::ConnectWaitEvent {
                        deadline_ms: now + 10_000,
                    };
                }
            }
            WifiOp::WaitDisconnect { uid, .. }
                if env.msg_id == c6_proto::RPC_RESP_WIFI_DISCONNECT && uid_match(uid) =>
            {
                let rc = c6_proto::decode_resp_field1(env.payload);
                console::info!("wifi", "Desconexion solicitada (rc={})", rc);
            }
            WifiOp::WaitStatus { uid, .. }
                if env.msg_id == c6_proto::RPC_RESP_WIFI_STA_GET_AP_INFO && uid_match(uid) =>
            {
                let (rc, ap) = c6_proto::decode_sta_ap_info(env.payload);
                if rc != 0 {
                    console::info!("wifi", "Estado STA: desconectado (rc={})", rc);
                } else {
                    console::info!(
                        "wifi",
                        "Conectado a '{}' | {} dBm {} | CH={} | {} | BSSID={:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
                        ap.ssid_str(),
                        ap.rssi,
                        rssi_bars(ap.rssi),
                        ap.channel,
                        c6_proto::authmode_name(ap.authmode),
                        ap.bssid[0], ap.bssid[1], ap.bssid[2], ap.bssid[3], ap.bssid[4], ap.bssid[5],
                    );
                }
            }
            other => {
                // Respuesta no esperada para el estado actual: preservar estado
                self.wifi_op = other;
            }
        }
    }

    fn log_status(&self) {
        match self.info {
            Some(i) => console::info!(
                "c6",
                "ESP32-C6 SDIO 4-bit @ 10 MHz | RCA=0x{:04X} funcs={} | VID=0x{:04X} DID=0x{:04X} | CCCR=0x{:02X} CAP=0x{:02X} CIS=0x{:05X} | hosted={} irqs={}",
                i.rca,
                i.num_funcs,
                i.vendor_id,
                i.device_id,
                i.cccr_rev,
                i.card_cap,
                i.cis_ptr,
                self.hosted_ready,
                dma_irq::sdio_irqs(),
            ),
            None => console::info!("c6", "ESP32-C6 no inicializado (ejecuta 'c6 init')"),
        }
    }

    fn dump_slchost(&self) {
        if self.info.is_none() {
            console::warn!("c6", "ESP32-C6 no inicializado (ejecuta 'c6 init')");
            return;
        }
        let res = (|| -> Result<(u32, u32, u32, u32, u32), SdHostError> {
            let tok = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_TOKEN_RDATA)?;
            let raw = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_INT_RAW)?;
            let st = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_INT_ST)?;
            let pkt = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_PKT_LEN)?;
            let w0 = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_CONF_W0)?;
            Ok((tok, raw, st, pkt, w0))
        })();

        match res {
            Ok((tok, raw, st, pkt, w0)) => {
                let tx_tokens = (tok >> 16) & 0x0FFF;
                let rx_bytes = pkt & 0x000F_FFFF;
                let new_pkt = (raw & (1 << 23)) != 0;
                console::info!(
                    "c6",
                    "SLCHOST | tx_tokens={} rx_len={} new_pkt={} irqs={} | INT_RAW=0x{:08X} ST=0x{:08X} CONF_W0=0x{:08X}",
                    tx_tokens,
                    rx_bytes,
                    new_pkt,
                    dma_irq::sdio_irqs(),
                    raw,
                    st,
                    w0,
                );
            }
            Err(e) => console::warn!("c6", "Error leyendo SLCHOST: {:?}", e),
        }
    }
}

impl Slice for EspC6 {
    fn name(&self) -> &'static str {
        "c6"
    }

    fn interests(&self) -> EventMask {
        EventMask::BOOT_COMPLETE
            .union(EventMask::C6)
            .union(EventMask::WIFI)
            .union(EventMask::FAST_TICK)
            .union(EventMask::NET)
            .union(EventMask::SDIO_IRQ)
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            Event::BootComplete => console::info!("c6", "ESP32-C6 listo en espera (usa 'c6 init')"),
            &Event::C6(cmd) => match cmd {
                C6Command::Init => match self.init_sdio() {
                    Ok(_) => {
                        self.log_status();
                        if let Err(e) = self.open_data_path() {
                            console::warn!("c6", "Error abriendo data path: {:?}", e);
                        }
                        self.dump_slchost();
                    }
                    Err(e) => console::warn!("c6", "Fallo al enumerar ESP32-C6 por SDIO: {:?}", e),
                },
                C6Command::Status => self.log_status(),
                C6Command::Regs => self.dump_slchost(),
                C6Command::Open => {
                    if let Err(e) = self.open_data_path() {
                        console::warn!("c6", "Error abriendo data path: {:?}", e);
                    }
                }
                C6Command::Rx => self.poll_rx_packet(),
                C6Command::Reset => {
                    self.hardware_reset();
                    console::info!("c6", "Reset físico de ESP32-C6 completado (usa 'c6 init')");
                }
            },
            Event::Wifi(cmd) => match cmd {
                WifiCommand::Mac => self.start_wifi_command(PendingWifiAction::Mac),
                WifiCommand::Scan => self.start_wifi_command(PendingWifiAction::Scan),
                WifiCommand::Connect(req) => {
                    self.connect_target = Some(**req);
                    self.connect_retries_left = WIFI_CONNECT_MAX_RETRIES;
                    self.start_wifi_command(PendingWifiAction::Connect(**req));
                }
                WifiCommand::Disconnect => self.wifi_disconnect(),
                WifiCommand::Status => self.wifi_status(),
            },
            Event::SdioIrq => {
                self.drain_rx();
                self.emit_wget_fs_action(bus);
                if self.hosted_ready {
                    sdhost::enable_sdio_slot1_irq();
                }
            }
            Event::FastTick => {
                self.poll_timers();
                self.emit_wget_fs_action(bus);
            }
            Event::Net(cmd) => match cmd {
                NetCommand::Status => self.net.log_status(),
                NetCommand::Dhcp => {
                    if !self.sta_connected {
                        console::warn!("net", "Wi-Fi no asociado (conecta primero con 'wifi -ssid:... -pwd:...')");
                    } else {
                        let mut tx = TxQueue::new();
                        self.net.start_dhcp(system::uptime_ms(), &mut tx);
                        self.flush_tx(&tx);
                    }
                }
                &NetCommand::Ping(ip) => {
                    let mut tx = TxQueue::new();
                    self.net.start_ping(ip, system::uptime_ms(), &mut tx);
                    self.flush_tx(&tx);
                }
                &NetCommand::Dns(host) => {
                    let mut tx = TxQueue::new();
                    self.net.start_dns(host, system::uptime_ms(), &mut tx);
                    self.flush_tx(&tx);
                }
                NetCommand::Wget(req) => {
                    if !self.net.is_bound() {
                        console::warn!("http", "Sin IP asignada (espera DHCP o ejecuta 'net dhcp')");
                    } else if self.pending_wget.is_some() || self.net.has_active_transfer() {
                        console::warn!("http", "Ya hay una descarga HTTP en curso");
                    } else {
                        // Pre-flight 1: validar ruta/SD/DuplicateStem antes de abrir TCP/DNS
                        self.pending_wget = Some(PendingWget {
                            host: req.host,
                            port: req.port,
                            url_path: req.url_path,
                            dst_path: req.dst_path,
                        });
                        bus.emit(Event::Fs(Box::new(FsCommand::StreamBegin {
                            path: req.dst_path,
                        })));
                    }
                }
                &NetCommand::StreamAck { ok } => {
                    if let Some(p) = self.pending_wget.take() {
                        if ok {
                            let mut tx = TxQueue::new();
                            self.net.start_wget(
                                p.host,
                                p.port,
                                p.url_path,
                                p.dst_path,
                                system::uptime_ms(),
                                &mut tx,
                            );
                            self.flush_tx(&tx);
                        } else {
                            crate::kernel::runtime::net::finish_http(false, 0);
                        }
                    } else {
                        let mut tx = TxQueue::new();
                        self.net.on_stream_ack(ok, system::uptime_ms(), &mut tx);
                        self.flush_tx(&tx);
                    }
                }
                NetCommand::SocketSync => {
                    if let Some(op) = crate::kernel::runtime::net_sock::take_req() {
                        let mut tx = TxQueue::new();
                        let rc = self.net.handle_sock_op(op, system::uptime_ms(), &mut tx);
                        self.flush_tx(&tx);
                        crate::kernel::runtime::net_sock::set_result(rc);
                    }
                }
                NetCommand::AbortWget => {
                    self.pending_wget = None;
                    let mut tx = TxQueue::new();
                    self.net.abort_wget(&mut tx);
                    self.flush_tx(&tx);
                }
                &NetCommand::NtpSync(host) => {
                    let mut tx = TxQueue::new();
                    let ov = if host.is_empty() { None } else { Some(host) };
                    self.net.start_sntp(ov, false, system::uptime_ms(), &mut tx);
                    self.flush_tx(&tx);
                }
                NetCommand::NtpStatus => self.net.log_ntp_status(),
                &NetCommand::NtpSetTz(tz_min) => {
                    self.net.set_ntp_tz(tz_min, system::uptime_ms());
                    self.emit_wget_fs_action(bus);
                }
                &NetCommand::NtpSetServer(host) => self.net.set_ntp_server(host),
                &NetCommand::NtpSetAuto(enabled) => self.net.set_ntp_auto(enabled),
            },
            _ => {}
        }
    }
}

fn if_type_name(t: u8) -> &'static str {
    match t {
        0 => "INVALID",
        1 => "STA",
        2 => "AP",
        3 => "SERIAL/RPC",
        4 => "HCI",
        5 => "PRIV",
        6 => "TEST",
        7 => "ETH",
        _ => "UNK",
    }
}

fn chip_id_name(id: u8) -> &'static str {
    match id {
        0 => "ESP32",
        2 => "ESP32-S2",
        5 => "ESP32-C3",
        9 => "ESP32-S3",
        12 => "ESP32-C2",
        13 => "ESP32-C6",
        16 => "ESP32-H2",
        18 => "ESP32-P4",
        _ => "Desconocido",
    }
}

fn strip_serial_tlv(buf: &[u8]) -> Option<&[u8]> {
    if buf.len() < 3 || buf[0] != 0x01 {
        return None;
    }
    let ep_len = u16::from_le_bytes([buf[1], buf[2]]) as usize;
    let p = 3 + ep_len;
    if p + 3 > buf.len() || buf[p] != 0x02 {
        return None;
    }
    let data_len = u16::from_le_bytes([buf[p + 1], buf[p + 2]]) as usize;
    let start = p + 3;
    if start + data_len > buf.len() {
        return None;
    }
    Some(&buf[start..start + data_len])
}

fn rssi_bars(rssi: i8) -> &'static str {
    if rssi >= -55 {
        "[####]"
    } else if rssi >= -67 {
        "[### ]"
    } else if rssi >= -78 {
        "[##  ]"
    } else {
        "[#   ]"
    }
}

fn log_async_event(msg_id: u32, payload: &[u8]) {
    match msg_id {
        c6_proto::RPC_EVENT_STA_SCAN_DONE => {
            console::info!("wifi", "Evento C6: escaneo finalizado");
        }
        c6_proto::RPC_EVENT_STA_CONNECTED => {
            let (ap, aid) = c6_proto::decode_event_connected(payload);
            console::info!(
                "wifi",
                "Conectado a '{}' | CH={} | {} | AID={} | BSSID={:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
                ap.ssid_str(),
                ap.channel,
                c6_proto::authmode_name(ap.authmode),
                aid,
                ap.bssid[0], ap.bssid[1], ap.bssid[2], ap.bssid[3], ap.bssid[4], ap.bssid[5],
            );
        }
        c6_proto::RPC_EVENT_STA_DISCONNECTED => {
            let (reason, rssi) = c6_proto::decode_event_disconnected(payload);
            let desc = match reason {
                15 => "timeout handshake (clave incorrecta?)",
                201 => "AP no encontrado",
                202 => "fallo de autenticacion",
                203 => "fallo de asociacion",
                205 => "timeout de conexion",
                _ => "desconectado",
            };
            console::warn!(
                "wifi",
                "Desconectado del AP (reason={}: {}, rssi={} dBm)",
                reason,
                desc,
                rssi,
            );
        }
        c6_proto::RPC_EVENT_WIFI_NO_ARGS => {
            let ev_id = c6_proto::decode_event_no_args(payload);
            let name = match ev_id {
                2 => "STA_START",
                3 => "STA_STOP",
                _ => "OTRO",
            };
            console::info!("wifi", "Evento C6: {} (id={})", name, ev_id);
        }
        _ => {}
    }
}