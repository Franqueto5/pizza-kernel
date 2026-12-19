use esp_hal::{
    gpio::{Level, Output, OutputConfig},
    peripherals::{GPIO6, GPIO7, GPIO8, GPIO9, GPIO10, GPIO11, GPIO12, GPIO13, GPIO47, GPIO48},
};

use crate::drivers::c6_proto::{self, ApRecord};
use crate::drivers::sdhost::{
    self, CMD_CHECK_CRC, CMD_RESP_EXPECT, CMD_SEND_INIT, CMD_WAIT_PRVDATA, SdHostError,
};
use crate::kernel::{C6Command, Event, EventBus, FsCommand, FsStr, NetCommand, Slice, WifiCommand};
use crate::platform::{console, system};
use crate::net::{NetStack, TxQueue, WgetFsAction};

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

#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub enum C6Error {
    Host(SdHostError),
    NoResponse,
    NoIoFunctions(u32),
    Timeout,
    BadRca,
    RpcErr(i32),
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
    bg_divider: u8,
    net: NetStack,
    pending_wget: Option<PendingWget>,
}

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
            bg_divider: 0,
            net: NetStack::new(),
            pending_wget: None,
        }
    }

    fn hardware_reset(&mut self) {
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
        sdhost::sdio_write_u32(C6_SLOT, 1, SLCHOST_FUNC1_INT_ENA, 0x00FF_FFFF)?;
        sdhost::sdio_rw_direct(C6_SLOT, true, 1, SLCHOST_CONF_W7, INTR_ESP_OPEN_DATA_PATH)?;

        let t0 = system::uptime_ms();
        while system::uptime_ms().saturating_sub(t0) < 500 {
            let raw = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_INT_RAW)?;
            let pkt = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_PKT_LEN)?;
            let avail = pkt.wrapping_sub(self.rx_got_bytes) & PKT_LEN_MASK;
            if (raw & INT_RX_NEW_PACKET) != 0 || avail > 0 {
                self.poll_rx_packet();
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
        let t0 = system::uptime_ms();
        loop {
            let tok_reg = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_TOKEN_RDATA)?;
            let tok = (tok_reg >> 16) & 0x0FFF;
            let free = tok.wrapping_sub(self.tx_sent_buffers) & 0x0FFF;
            if free >= 1 {
                break;
            }
            if system::uptime_ms().saturating_sub(t0) > 500 {
                return Err(C6Error::Timeout);
            }
            system::delay_ms(5);
        }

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

        let t0 = system::uptime_ms();
        loop {
            let tok_reg = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_TOKEN_RDATA)?;
            let tok = (tok_reg >> 16) & 0x0FFF;
            let free = tok.wrapping_sub(self.tx_sent_buffers) & 0x0FFF;
            if free >= 1 {
                break;
            }
            if system::uptime_ms().saturating_sub(t0) > 500 {
                return Err(C6Error::Timeout);
            }
            system::delay_ms(5);
        }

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

    /// Drena eventos async y tramas Ethernet (`if_type=1`) del C6 cada 50 ms + timers DHCP/Ping.
    fn poll_background(&mut self) {
        if !self.hosted_ready {
            return;
        }
                let active = self.net.has_active_transfer();
        self.bg_divider = self.bg_divider.wrapping_add(1);
        if !active && (self.bg_divider & 1) != 0 {
            return;
        }

        let max_burst = if active { 8 } else { 4 };
        let mut idle_waits = 0u8;
        for _ in 0..max_burst {
            let Ok(pkt) = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_PKT_LEN) else {
                break;
            };
            let avail = (pkt.wrapping_sub(self.rx_got_bytes) & PKT_LEN_MASK) as usize;
            if avail == 0 {
                if self.net.has_active_transfer() && idle_waits < 3 {
                    idle_waits += 1;
                    system::delay_ms(3);
                    continue;
                }
                break;
            }
            idle_waits = 0;

            let mut rx_buf = [0u8; 2048];
            let to_read = avail.min(rx_buf.len());
            let addr = SLCHOST_CMD53_END_ADDR - (to_read as u32);
            if sdhost::sdio_rw_extended(C6_SLOT, false, 1, addr, &mut rx_buf, to_read).is_err() {
                break;
            }
            self.rx_got_bytes = self.rx_got_bytes.wrapping_add(to_read as u32) & PKT_LEN_MASK;
            let _ = sdhost::sdio_write_u32(C6_SLOT, 1, SLCHOST_INT_CLR, INT_RX_NEW_PACKET);

            let now = system::uptime_ms();
            let mut pos = 0usize;
            while pos + 12 <= to_read {
                let if_type = rx_buf[pos] & 0x0F;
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
                        let pb = strip_serial_tlv(frag).unwrap_or(frag);
                        if let Some(env) = c6_proto::decode_rpc_envelope(pb) {
                            if env.msg_type == c6_proto::RPC_TYPE_EVENT {
                                self.handle_async_event(env.msg_id, env.payload);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        let mut tx = TxQueue::new();
        self.net.poll(system::uptime_ms(), &mut tx);
        self.flush_tx(&tx);
    }

    fn emit_completed_dl(&mut self, bus: &mut EventBus) {
        if let Some(dl) = self.net.take_completed_download() {
            bus.emit(Event::Fs(FsCommand::SavePsram {
                path: dl.path,
                offset: dl.offset,
                len: dl.len,
            }));
        }
        if let Some(action) = self.net.take_wget_fs_action() {
            match action {
                WgetFsAction::Chunk {
                    offset,
                    len,
                    is_final,
                } => {
                    bus.emit(Event::Fs(FsCommand::StreamChunk {
                        offset,
                        len,
                        is_final,
                    }));
                }
                WgetFsAction::Abort => {
                    bus.emit(Event::Fs(FsCommand::StreamAbort));
                }
            }
        }
    }

    /// Envía un RPC y espera su respuesta (reensamblando `MORE_FRAGMENT` y logueando eventos async).
    fn rpc_call(
        &mut self,
        req_pb: &[u8],
        expected_resp_id: u32,
        expected_uid: u32,
        out_payload: &mut [u8],
        timeout_ms: u64,
    ) -> Result<usize, C6Error> {
        self.send_rpc_frame(req_pb)?;
        self.wait_rpc_msg(
            c6_proto::RPC_TYPE_RESP,
            expected_resp_id,
            expected_uid,
            out_payload,
            timeout_ms,
        )
    }

    fn wait_rpc_msg(
        &mut self,
        want_type: u32,
        want_id: u32,
        want_uid: u32,
        out_payload: &mut [u8],
        timeout_ms: u64,
    ) -> Result<usize, C6Error> {
        let mut rx_buf = [0u8; 2048];
        let mut tlv_buf = [0u8; 2560];
        let mut tlv_len = 0usize;
        let t0 = system::uptime_ms();

        while system::uptime_ms().saturating_sub(t0) < timeout_ms {
            let pkt = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_PKT_LEN)?;
            let avail = (pkt.wrapping_sub(self.rx_got_bytes) & PKT_LEN_MASK) as usize;
            if avail == 0 {
                system::delay_ms(10);
                continue;
            }

            let to_read = avail.min(rx_buf.len());
            let addr = SLCHOST_CMD53_END_ADDR - (to_read as u32);
            sdhost::sdio_rw_extended(C6_SLOT, false, 1, addr, &mut rx_buf, to_read)?;
            self.rx_got_bytes = self.rx_got_bytes.wrapping_add(to_read as u32) & PKT_LEN_MASK;
            let _ = sdhost::sdio_write_u32(C6_SLOT, 1, SLCHOST_INT_CLR, INT_RX_NEW_PACKET);
            let mut pos = 0usize;
            let mut found: Option<usize> = None;
            let mut eth_tx = TxQueue::new();
            let now = system::uptime_ms();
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

                if if_type == 1 {
                    self.net.on_rx_eth(frag, now, &mut eth_tx);
                    continue;
                }
                if if_type != 3 {
                    continue;
                }
                let room = tlv_buf.len().saturating_sub(tlv_len);
                let take = frag.len().min(room);
                tlv_buf[tlv_len..tlv_len + take].copy_from_slice(&frag[..take]);
                tlv_len += take;

                if (flags & 0x01) != 0 {
                    continue; // MORE_FRAGMENT: esperar siguiente bloque
                }

                let pb = strip_serial_tlv(&tlv_buf[..tlv_len]).unwrap_or(&tlv_buf[..tlv_len]);
                if let Some(env) = c6_proto::decode_rpc_envelope(pb) {
                    let uid_ok = want_uid == 0 || env.uid == 0 || env.uid == want_uid;
                    if found.is_none() && env.msg_type == want_type && env.msg_id == want_id && uid_ok {
                        let n = env.payload.len().min(out_payload.len());
                        out_payload[..n].copy_from_slice(&env.payload[..n]);
                        found = Some(n);
                    } else if env.msg_type == c6_proto::RPC_TYPE_EVENT {
                        self.handle_async_event(env.msg_id, env.payload);
                    }
                }
                tlv_len = 0;
            }
            self.flush_tx(&eth_tx);
            if let Some(n) = found {
                return Ok(n);
            }
            
        }
        Err(C6Error::Timeout)
    }

    fn ensure_wifi_sta(&mut self) -> Result<(), C6Error> {
        if !self.hosted_ready {
            console::warn!("wifi", "ESP32-C6 no listo (ejecuta 'c6 init' primero)");
            return Err(C6Error::NoResponse);
        }
        if self.wifi_started {
            return Ok(());
        }

        let mut req = [0u8; 160];
        let mut resp = [0u8; 64];

        // 1) esp_wifi_init(WIFI_INIT_CONFIG_DEFAULT)
        let uid = self.next_uid();
        let n = c6_proto::encode_wifi_init(&mut req, uid);
        let rn = self.rpc_call(&req[..n], c6_proto::RPC_RESP_WIFI_INIT, uid, &mut resp, 2000)?;
        let rc = c6_proto::decode_resp_field1(&resp[..rn]);
        if rc != 0 {
            return Err(C6Error::RpcErr(rc));
        }

        // 2) esp_wifi_set_mode(WIFI_MODE_STA)
        let uid = self.next_uid();
        let n = c6_proto::encode_set_wifi_mode(&mut req, uid, c6_proto::WIFI_MODE_STA);
        let rn = self.rpc_call(&req[..n], c6_proto::RPC_RESP_SET_WIFI_MODE, uid, &mut resp, 2000)?;
        let rc = c6_proto::decode_resp_field1(&resp[..rn]);
        if rc != 0 {
            return Err(C6Error::RpcErr(rc));
        }

       // 3) esp_wifi_start()
        let uid = self.next_uid();
        let n = c6_proto::encode_rpc_req(&mut req, c6_proto::RPC_REQ_WIFI_START, uid, &[]);
        let rn = self.rpc_call(&req[..n], c6_proto::RPC_RESP_WIFI_START, uid, &mut resp, 2000)?;
        let rc = c6_proto::decode_resp_field1(&resp[..rn]);
        if rc != 0 {
            return Err(C6Error::RpcErr(rc));
        }

        // 3b) Desactivar Modem Power Save (WIFI_PS_NONE) para baja latencia estable
        let uid = self.next_uid();
        let n = c6_proto::encode_set_ps(&mut req, uid, c6_proto::WIFI_PS_NONE);
        if let Ok(rn) = self.rpc_call(&req[..n], c6_proto::RPC_RESP_WIFI_SET_PS, uid, &mut resp, 1500) {
            let rc = c6_proto::decode_resp_field1(&resp[..rn]);
            if rc != 0 {
                console::warn!("wifi", "WifiSetPs(NONE) devolvio rc={}", rc);
            }
        }

        // 4) Cargar MAC STA real en NetStack antes de que llegue STA_CONNECTED
        if !self.net.has_mac() {
            let uid = self.next_uid();
            let n = c6_proto::encode_get_mac(&mut req, uid, c6_proto::WIFI_IF_STA);
            if let Ok(rn) = self.rpc_call(&req[..n], c6_proto::RPC_RESP_GET_MAC, uid, &mut resp, 1500) {
                let (rc, mac, len) = c6_proto::decode_get_mac(&resp[..rn]);
                if rc == 0 && len == 6 {
                    let mut m = [0u8; 6];
                    m.copy_from_slice(&mac[..6]);
                    self.net.set_mac(m);
                }
            }
        }
        if self.sta_connected && !self.net.is_bound() {
            let mut tx = TxQueue::new();
            self.net.on_link_up(system::uptime_ms(), &mut tx);
            self.flush_tx(&tx);
        }

        system::delay_ms(150);

        let uid = self.next_uid();
        let n = c6_proto::encode_rpc_req(&mut req, c6_proto::RPC_REQ_WIFI_GET_COUNTRY, uid, &[]);
        if let Ok(rn) = self.rpc_call(&req[..n], c6_proto::RPC_RESP_WIFI_GET_COUNTRY, uid, &mut resp, 1500) {
            let (rc, cc, schan, nchan, tx_pwr) = c6_proto::decode_country(&resp[..rn]);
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
        } else {
            console::info!("wifi", "Subsistema Wi-Fi STA iniciado en ESP32-C6");
        }

        self.wifi_started = true;
        Ok(())
    }

    fn wifi_mac(&mut self) {
        if let Err(e) = self.ensure_wifi_sta() {
            console::warn!("wifi", "No se pudo iniciar Wi-Fi STA: {:?}", e);
            return;
        }
        let mut req = [0u8; 32];
        let mut resp = [0u8; 64];
        let uid = self.next_uid();
        let n = c6_proto::encode_get_mac(&mut req, uid, c6_proto::WIFI_IF_STA);
        match self.rpc_call(&req[..n], c6_proto::RPC_RESP_GET_MAC, uid, &mut resp, 2000) {
            Ok(rn) => {
                let (rc, mac, len) = c6_proto::decode_get_mac(&resp[..rn]);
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
            Err(e) => console::warn!("wifi", "Error pidiendo MAC: {:?}", e),
        }
    }

    fn wifi_scan(&mut self) {
        if let Err(e) = self.ensure_wifi_sta() {
            console::warn!("wifi", "No se pudo iniciar Wi-Fi STA: {:?}", e);
            return;
        }
        console::info!("wifi", "Escaneando redes Wi-Fi...");

        let mut req = [0u8; 64];
        let mut resp = [0u8; 2560];
        let t_scan = system::uptime_ms();

        // 1) Scan no bloqueante con configuración explícita (todos los canales, active 120..300 ms)
        let uid = self.next_uid();
        let n = c6_proto::encode_scan_start(&mut req, uid, false);
        let rn = match self.rpc_call(&req[..n], c6_proto::RPC_RESP_WIFI_SCAN_START, uid, &mut resp, 3000) {
            Ok(v) => v,
            Err(e) => {
                console::warn!("wifi", "Error iniciando escaneo: {:?}", e);
                return;
            }
        };
        let rc = c6_proto::decode_resp_field1(&resp[..rn]);
        if rc != 0 {
            console::warn!("wifi", "ScanStart devolvio error rc={}", rc);
            return;
        }

        // 2) Esperar evento STA_SCAN_DONE (hasta 10 s)
        let ev_n = match self.wait_rpc_msg(
            c6_proto::RPC_TYPE_EVENT,
            c6_proto::RPC_EVENT_STA_SCAN_DONE,
            0,
            &mut resp,
            10_000,
        ) {
            Ok(v) => v,
            Err(e) => {
                console::warn!("wifi", "Timeout esperando fin de escaneo: {:?}", e);
                return;
            }
        };
        let (st, ev_num, scan_id) = c6_proto::decode_event_scan_done(&resp[..ev_n]);
        console::info!(
            "wifi",
            "Escaneo finalizado en {} ms (status={}, aps={}, id={})",
            system::uptime_ms().saturating_sub(t_scan),
            st,
            ev_num,
            scan_id,
        );

        // 3) Cantidad de APs detectados
        let uid = self.next_uid();
        let n = c6_proto::encode_rpc_req(&mut req, c6_proto::RPC_REQ_WIFI_SCAN_GET_AP_NUM, uid, &[]);
        let rn = match self.rpc_call(&req[..n], c6_proto::RPC_RESP_WIFI_SCAN_GET_AP_NUM, uid, &mut resp, 2000) {
            Ok(v) => v,
            Err(e) => {
                console::warn!("wifi", "Error consultando cantidad de APs: {:?}", e);
                return;
            }
        };
        let (rc, total) = c6_proto::decode_scan_ap_num(&resp[..rn]);
        if rc != 0 {
            console::warn!("wifi", "ScanGetApNum error rc={}", rc);
            return;
        }
        if total == 0 {
            console::info!("wifi", "No se detectaron redes Wi-Fi cercanas");
            return;
        }

        // 4) Traer hasta 16 registros y ordenarlos de MENOR a MAYOR señal (las más fuertes abajo)
        let want = total.min(16);
        let uid = self.next_uid();
        let n = c6_proto::encode_scan_get_records(&mut req, uid, want);
        let rn = match self.rpc_call(
            &req[..n],
            c6_proto::RPC_RESP_WIFI_SCAN_GET_AP_RECORDS,
            uid,
            &mut resp,
            3000,
        ) {
            Ok(v) => v,
            Err(e) => {
                console::warn!("wifi", "Error leyendo lista de redes: {:?}", e);
                return;
            }
        };

        let mut aps = [ApRecord::empty(); 16];
        let (rc, count) = c6_proto::decode_scan_records(&resp[..rn], &mut aps);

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

    fn wifi_connect(&mut self, ssid: &str, pwd: &str) {
        if let Err(e) = self.ensure_wifi_sta() {
            console::warn!("wifi", "No se pudo iniciar Wi-Fi STA: {:?}", e);
            return;
        }
        if self.sta_connected {
            self.wifi_disconnect();
            system::delay_ms(150);
            self.bg_divider = 1;
            self.poll_background();
        }
        console::info!("wifi", "Conectando a '{}'...", ssid);

        let mut req = [0u8; 192];
        let mut resp = [0u8; 256];

        // 1) Configurar credenciales STA
        let uid = self.next_uid();
        let n = c6_proto::encode_set_sta_config(&mut req, uid, ssid, pwd);
        let rn = match self.rpc_call(&req[..n], c6_proto::RPC_RESP_WIFI_SET_CONFIG, uid, &mut resp, 2000) {
            Ok(v) => v,
            Err(e) => {
                console::warn!("wifi", "Error en WifiSetConfig: {:?}", e);
                return;
            }
        };
        let rc = c6_proto::decode_resp_field1(&resp[..rn]);
        if rc != 0 {
            console::warn!("wifi", "WifiSetConfig rechazo config (rc={})", rc);
            return;
        }

        // 2) Lanzar conexión
        let uid = self.next_uid();
        let n = c6_proto::encode_rpc_req(&mut req, c6_proto::RPC_REQ_WIFI_CONNECT, uid, &[]);
        let rn = match self.rpc_call(&req[..n], c6_proto::RPC_RESP_WIFI_CONNECT, uid, &mut resp, 3000) {
            Ok(v) => v,
            Err(e) => {
                console::warn!("wifi", "Error en WifiConnect: {:?}", e);
                return;
            }
        };
        let rc = c6_proto::decode_resp_field1(&resp[..rn]);
        if rc != 0 {
            console::warn!("wifi", "WifiConnect devolvio error rc={}", rc);
            return;
        }

        // 3) Esperar evento STA_CONNECTED (o STA_DISCONNECTED) hasta 10 s
        let mut ev_buf = [0u8; 256];
        match self.wait_connect_result(&mut ev_buf, 10_000) {
            Ok(()) => {}
            Err(e) => console::warn!("wifi", "Sin confirmacion de asociacion Wi-Fi: {:?}", e),
        }
    }

    fn wait_connect_result(&mut self, ev_buf: &mut [u8], timeout_ms: u64) -> Result<(), C6Error> {
        let mut rx_buf = [0u8; 1024];
        let t0 = system::uptime_ms();
        while system::uptime_ms().saturating_sub(t0) < timeout_ms {
            let pkt = sdhost::sdio_read_u32(C6_SLOT, 1, SLCHOST_PKT_LEN)?;
            let avail = (pkt.wrapping_sub(self.rx_got_bytes) & PKT_LEN_MASK) as usize;
            if avail == 0 {
                system::delay_ms(20);
                continue;
            }
            let to_read = avail.min(rx_buf.len());
            let addr = SLCHOST_CMD53_END_ADDR - (to_read as u32);
            sdhost::sdio_rw_extended(C6_SLOT, false, 1, addr, &mut rx_buf, to_read)?;
            self.rx_got_bytes = self.rx_got_bytes.wrapping_add(to_read as u32) & PKT_LEN_MASK;
            let _ = sdhost::sdio_write_u32(C6_SLOT, 1, SLCHOST_INT_CLR, INT_RX_NEW_PACKET);

            let mut pos = 0usize;
            while pos + 12 <= to_read {
                let if_type = rx_buf[pos] & 0x0F;
                let pay_len = u16::from_le_bytes([rx_buf[pos + 2], rx_buf[pos + 3]]) as usize;
                let offset = u16::from_le_bytes([rx_buf[pos + 4], rx_buf[pos + 5]]) as usize;
                if offset < 12 || pos + offset + pay_len > to_read {
                    break;
                }
                let frag = &rx_buf[pos + offset..pos + offset + pay_len];
                pos += offset + pay_len;

                if if_type == 1 {
                    let mut tx = TxQueue::new();
                    self.net.on_rx_eth(frag, system::uptime_ms(), &mut tx);
                    self.flush_tx(&tx);
                    continue;
                }
                if if_type != 3 {
                    continue;
                }
                let pb = strip_serial_tlv(frag).unwrap_or(frag);
                if let Some(env) = c6_proto::decode_rpc_envelope(pb) {
                    if env.msg_type == c6_proto::RPC_TYPE_EVENT {
                        let n = env.payload.len().min(ev_buf.len());
                        ev_buf[..n].copy_from_slice(&env.payload[..n]);
                        self.handle_async_event(env.msg_id, &ev_buf[..n]);
                        if env.msg_id == c6_proto::RPC_EVENT_STA_CONNECTED
                            || env.msg_id == c6_proto::RPC_EVENT_STA_DISCONNECTED
                        {
                            return Ok(());
                        }
                    }
                }
            }
        }
        Err(C6Error::Timeout)
    }

    fn wifi_status(&mut self) {
        if !self.wifi_started {
            console::info!("wifi", "Wi-Fi no iniciado (usa 'wifi scan' o 'wifi -ssid:... -pwd:...')");
            return;
        }
        let mut req = [0u8; 32];
        let mut resp = [0u8; 256];
        let uid = self.next_uid();
        let n = c6_proto::encode_rpc_req(&mut req, c6_proto::RPC_REQ_WIFI_STA_GET_AP_INFO, uid, &[]);
        match self.rpc_call(&req[..n], c6_proto::RPC_RESP_WIFI_STA_GET_AP_INFO, uid, &mut resp, 2000) {
            Ok(rn) => {
                let (rc, ap) = c6_proto::decode_sta_ap_info(&resp[..rn]);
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
            Err(e) => console::warn!("wifi", "Error consultando estado Wi-Fi: {:?}", e),
        }
    }

    fn wifi_disconnect(&mut self) {
        if !self.wifi_started {
            console::info!("wifi", "Wi-Fi no iniciado");
            return;
        }
        let mut req = [0u8; 32];
        let mut resp = [0u8; 64];
        let uid = self.next_uid();
        let n = c6_proto::encode_rpc_req(&mut req, c6_proto::RPC_REQ_WIFI_DISCONNECT, uid, &[]);
        match self.rpc_call(&req[..n], c6_proto::RPC_RESP_WIFI_DISCONNECT, uid, &mut resp, 2000) {
            Ok(rn) => {
                let rc = c6_proto::decode_resp_field1(&resp[..rn]);
                console::info!("wifi", "Desconexion solicitada (rc={})", rc);
            }
            Err(e) => console::warn!("wifi", "Error desconectando Wi-Fi: {:?}", e),
        }
    }

    fn log_status(&self) {
        match self.info {
            Some(i) => console::info!(
                "c6",
                "ESP32-C6 SDIO 4-bit @ 10 MHz | RCA=0x{:04X} funcs={} | VID=0x{:04X} DID=0x{:04X} | CCCR=0x{:02X} CAP=0x{:02X} CIS=0x{:05X} | hosted={}",
                i.rca,
                i.num_funcs,
                i.vendor_id,
                i.device_id,
                i.cccr_rev,
                i.card_cap,
                i.cis_ptr,
                self.hosted_ready,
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
                    "SLCHOST | tx_tokens={} rx_len={} new_pkt={} | INT_RAW=0x{:08X} ST=0x{:08X} CONF_W0=0x{:08X}",
                    tx_tokens,
                    rx_bytes,
                    new_pkt,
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
            &Event::Wifi(cmd) => match cmd {
                WifiCommand::Mac => self.wifi_mac(),
                WifiCommand::Scan => self.wifi_scan(),
                WifiCommand::Connect { ssid, pwd } => {
                    self.wifi_connect(ssid.as_str(), pwd.as_str());
                }
                WifiCommand::Disconnect => self.wifi_disconnect(),
                WifiCommand::Status => self.wifi_status(),
            },
            Event::FastTick => {
                self.poll_background();
                self.emit_completed_dl(bus);
            }
            &Event::Net(cmd) => match cmd {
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
                NetCommand::Ping(ip) => {
                    let mut tx = TxQueue::new();
                    self.net.start_ping(ip, system::uptime_ms(), &mut tx);
                    self.flush_tx(&tx);
                }
                NetCommand::Dns(host) => {
                    let mut tx = TxQueue::new();
                    self.net.start_dns(host, system::uptime_ms(), &mut tx);
                    self.flush_tx(&tx);
                }
                NetCommand::Wget {
                    host,
                    port,
                    url_path,
                    dst_path,
                } => {
                    if !self.net.is_bound() {
                        console::warn!("http", "Sin IP asignada (espera DHCP o ejecuta 'net dhcp')");
                    } else if self.pending_wget.is_some() || self.net.has_active_transfer() {
                        console::warn!("http", "Ya hay una descarga HTTP en curso");
                    } else {
                        // Pre-flight 1: validar ruta/SD/DuplicateStem antes de abrir TCP/DNS
                        self.pending_wget = Some(PendingWget {
                            host,
                            port,
                            url_path,
                            dst_path,
                        });
                        bus.emit(Event::Fs(FsCommand::StreamBegin { path: dst_path }));
                    }
                }
                NetCommand::StreamAck { ok } => {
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
                        }
                    } else {
                        let mut tx = TxQueue::new();
                        self.net.on_stream_ack(ok, system::uptime_ms(), &mut tx);
                        self.flush_tx(&tx);
                    }
                }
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