use alloc::boxed::Box;

pub use crate::platform::smp::{Core1Job, Core1Result};

/// Rotación lógica en sentido horario respecto al panel físico (800x1280).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Portrait0,
    Landscape90,
    Portrait180,
    Landscape270,
}

#[allow(dead_code)]
impl Orientation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Portrait0 => "0 deg Portrait",
            Self::Landscape90 => "90 deg Landscape",
            Self::Portrait180 => "180 deg Portrait",
            Self::Landscape270 => "270 deg Landscape",
        }
    }

    pub const fn next_cw(self) -> Self {
        match self {
            Self::Portrait0 => Self::Landscape90,
            Self::Landscape90 => Self::Portrait180,
            Self::Portrait180 => Self::Landscape270,
            Self::Landscape270 => Self::Portrait0,
        }
    }

    pub const fn logical_size(self, phys_w: i32, phys_h: i32) -> (i32, i32) {
        match self {
            Self::Portrait0 | Self::Portrait180 => (phys_w, phys_h),
            Self::Landscape90 | Self::Landscape270 => (phys_h, phys_w),
        }
    }

    /// Convierte coordenadas físicas del panel táctil `(px, py)` a coordenadas lógicas rotadas.
    pub fn map_touch(self, px: u16, py: u16, phys_w: i32, phys_h: i32) -> (i32, i32) {
        let px = (px as i32).clamp(0, phys_w - 1);
        let py = (py as i32).clamp(0, phys_h - 1);
        match self {
            Self::Portrait0 => (px, py),
            Self::Landscape90 => (py, phys_w - 1 - px),
            Self::Portrait180 => (phys_w - 1 - px, phys_h - 1 - py),
            Self::Landscape270 => (phys_h - 1 - py, px),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LedColor {
    Off,
    Red,
    Green,
    Blue,
    Yellow,
    Cyan,
    Magenta,
    White,
}

impl LedColor {
    pub fn rgb(self) -> (bool, bool, bool) {
        match self {
            Self::Off => (false, false, false),
            Self::Red => (true, false, false),
            Self::Green => (false, true, false),
            Self::Blue => (false, false, true),
            Self::Yellow => (true, true, false),
            Self::Cyan => (false, true, true),
            Self::Magenta => (true, false, true),
            Self::White => (true, true, true),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "OFF",
            Self::Red => "RED",
            Self::Green => "GREEN",
            Self::Blue => "BLUE",
            Self::Yellow => "YELLOW",
            Self::Cyan => "CYAN",
            Self::Magenta => "MAGENTA",
            Self::White => "WHITE",
        }
    }
}

#[derive(Clone, Copy)]
pub enum LedAction {
    Set(LedColor),
    Toggle,
    Status,
}

#[derive(Clone, Copy)]
pub enum I2cCommand {
    Scan(u8),
}

#[derive(Clone, Copy)]
pub enum ExpanderCommand {
    Status,
    Backlight(bool),
    LcdPower(bool),
    LcdReset,
    AmpPower(bool),
}

#[derive(Clone, Copy)]
pub enum ExpanderEvent {
    LcdPowerReady(bool),
    LcdResetDone(bool),
}

#[derive(Clone, Copy)]
pub enum PsramCommand {
    Info,
    Test,
}

#[derive(Clone, Copy)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub min: u8,
    pub sec: u8,
}

#[derive(Clone, Copy)]
pub enum RtcCommand {
    Get,
    Sample,
    Set(DateTime),
}

#[derive(Clone, Copy)]
pub enum ImuCommand {
    Read,
    Sample,
    ToggleLive,
}

#[derive(Clone, Copy)]
pub enum PowerCommand {
    Status,
    Sample,
}

#[derive(Clone, Copy)]
pub enum TouchCommand {
    Init,
    EnsureInit,
    Read,
    ToggleLive,
    SetEnabled(bool),
}

#[derive(Clone, Copy)]
pub enum SdCommand {
    Init,
    Info,
    Dump(u32),
    Format,
    RunInitRc,
    SaveInitRc { append: bool },
}

#[derive(Clone, Copy)]
pub struct FsStr<const N: usize> {
    pub buf: [u8; N],
    pub len: u8,
}

impl<const N: usize> FsStr<N> {
    pub fn from_str(s: &str) -> Self {
        let mut buf = [0u8; N];
        let bytes = s.as_bytes();
        let n = bytes.len().min(N);
        buf[..n].copy_from_slice(&bytes[..n]);
        Self { buf, len: n as u8 }
    }

    pub fn as_str(&self) -> &str {
        let n = (self.len as usize).min(N);
        core::str::from_utf8(&self.buf[..n]).unwrap_or("")
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsDirKind {
    Bin,
    Img,
    Aud,
    Vid,
    Cfg,
    Logs,
}

#[derive(Clone, Copy)]
pub enum FsCommand {
    Ls(FsStr<96>),
    Cat(FsStr<96>),
    Write { path: FsStr<96>, text: FsStr<48> },
    Rm(FsStr<96>),
    Open { kind: FsDirKind, target: FsStr<96> },
    StreamBegin { path: FsStr<96> },
    StreamChunk { offset: u32, len: u32, is_final: bool },
    StreamAbort,
}

#[derive(Clone, Copy)]
pub enum ArbiterCommand {
    Status,
    LockSdWrite,
    UnlockSdWrite,
}

#[derive(Clone, Copy)]
pub enum C6Command {
    Init,
    Status,
    Regs,
    Open,
    Rx,
    Reset,
}

#[derive(Clone, Copy)]
pub struct WifiConnectRequest {
    pub ssid: FsStr<32>,
    pub pwd: FsStr<48>,
}

pub enum WifiCommand {
    Mac,
    Scan,
    Connect(Box<WifiConnectRequest>),
    Disconnect,
    Status,
}

#[derive(Clone, Copy)]
pub struct WgetRequest {
    pub host: FsStr<48>,
    pub port: u16,
    pub url_path: FsStr<128>,
    pub dst_path: FsStr<96>,
}

pub enum NetCommand {
    Status,
    Dhcp,
    Ping([u8; 4]),
    Dns(FsStr<48>),
    Wget(Box<WgetRequest>),
    StreamAck { ok: bool },
    /// Despacho síncrono de una operación de socket TCP/UDP en `kernel::runtime::net_sock`.
    SocketSync,
    /// Aborta de forma limpia cualquier descarga HTTP `wget` en curso (limpieza al salir de `/bin`).
    AbortWget,
    NtpSync(FsStr<48>),
    NtpStatus,
    NtpSetTz(i16),
    NtpSetServer(FsStr<48>),
    NtpSetAuto(bool),
}

#[derive(Clone, Copy)]
pub struct PowerSample {
    pub vbus_mv: u32,
    pub vbat_mv: u32,
    pub bat_pct: u8,
    pub usb_ok: bool,
    pub charging: bool,
}

#[derive(Clone, Copy)]
pub struct ImuData {
    pub accel_mg: [i16; 3],
    pub gyro_mdps: [i32; 3],
    pub temp_dc: i16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TouchPoint {
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

impl TouchPoint {
    pub const ZERO: Self = Self { id: 0, x: 0, y: 0 };
}

#[derive(Clone, Copy, Debug)]
pub struct TouchFrame {
    pub count: u8,
    pub points: [TouchPoint; crate::kernel::touch_tracker::MAX_TOUCH_POINTS],
}

impl TouchFrame {
    pub const fn empty() -> Self {
        Self {
            count: 0,
            points: [TouchPoint::ZERO; crate::kernel::touch_tracker::MAX_TOUCH_POINTS],
        }
    }

    pub fn points(&self) -> &[TouchPoint] {
        &self.points[..usize::from(self.count).min(crate::kernel::touch_tracker::MAX_TOUCH_POINTS)]
    }
}

impl ImuData {
    pub fn gravity_axis(&self) -> &'static str {
        let [x, y, z] = self.accel_mg;
        let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
        if ax >= ay && ax >= az && ax >= 700 {
            if x >= 0 { "+X" } else { "-X" }
        } else if ay >= ax && ay >= az && ay >= 700 {
            if y >= 0 { "+Y" } else { "-Y" }
        } else if az >= 700 {
            if z >= 0 { "+Z" } else { "-Z" }
        } else {
            "inclinado"
        }
    }
}

#[derive(Clone, Copy)]
pub enum Telemetry {
    Rtc(DateTime, bool),
    Power(PowerSample),
    Imu(ImuData),
}

#[derive(Clone, Copy)]
pub struct DashboardData {
    pub rtc: Option<(DateTime, bool)>,
    pub power: Option<PowerSample>,
    pub imu: Option<ImuData>,
    pub uptime_ms: u32,
    pub heap_used: usize,
    pub heap_total: usize,
    pub tick: u32,
}

#[derive(Clone, Copy)]
pub enum DashboardCommand {
    On,
    Off,
    Toggle,
}

/// Comandos de alto nivel de composición de vistas y ciclo de vida UI (`services/compositor.rs`).
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub enum CompositorCommand {
    ShowBars,
    ShowFill(u16),
    ShowDemo,
    SetOrientation(Orientation),
    RotateNext,
    ShowImageRaw { raw_offset: u32, raw_len: u32 },
    EnterApp,
    ExitApp,
}

/// Comandos puros de hardware y renderizado hacia `drivers/display.rs` (`C2-M08`).
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub enum DisplayCommand {
    Init,
    InitBist,
    Bars,
    Demo,
    Dashboard(DashboardData),
    Fill(u16),
    SetOrientation(Orientation),
    ToggleVpg,
    DumpRegs,
    Terminal(CommandLine, KbdState),
    BlitImage {
        width: u16,
        height: u16,
        rgb_offset: u32,
        used_hw: bool,
        is_rgb565: bool,
    },
    ShowVideoFrame {
        width: u16,
        height: u16,
        rgb_offset: u32,
        used_hw: bool,
        is_rgb565: bool,
    },
    /// Publica el puntero actual del backbuffer RGB565 en `kernel::runtime::display`.
    AppSyncSurface,
    /// Presenta el backbuffer escrito por una app (`/bin`) y publica el siguiente backbuffer.
    AppPresent {
        dirty_offset: u32,
        dirty_len: u32,
    },
    /// Presenta un rectángulo 2D en coordenadas físicas del panel (Fase 25, `IFACE_DISPLAY` v2).
    AppPresentRect {
        x: u16,
        y: u16,
        w: u16,
        h: u16,
    },
    /// Escala por hardware PPA desde `APP_DMA_BOUNCE` directo al backbuffer HW (Fase 38, `IFACE_DISPLAY` v3).
    AppPresentScaled {
        src_w: u16,
        src_h: u16,
        flags: u32,
    },
}

#[derive(Clone, Copy)]
pub enum DisplayEvent {
    Ready,
    OrientationChanged(Orientation),
}

#[derive(Clone, Copy)]
pub enum SmpCommand {
    Status,
    Ping,
    Bench,
    Bg(u32),
}



#[derive(Clone, Copy)]
pub struct CommandLine {
    pub buf: [u8; 64],
    pub len: u8,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct KbdState {
    pub shift: bool,
    pub symbols: bool,
}

impl CommandLine {
    pub const fn empty() -> Self {
        Self {
            buf: [0; 64],
            len: 0,
        }
    }

    pub fn from_str(s: &str) -> Self {
        let mut out = Self::empty();
        let bytes = s.as_bytes();
        let n = bytes.len().min(out.buf.len());
        out.buf[..n].copy_from_slice(&bytes[..n]);
        out.len = n as u8;
        out
    }

    pub fn push_char(&mut self, ch: char) -> bool {
        let mut tmp = [0u8; 4];
        let bytes = ch.encode_utf8(&mut tmp).as_bytes();
        let idx = self.len as usize;
        if idx + bytes.len() > self.buf.len() {
            return false;
        }
        self.buf[idx..idx + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len() as u8;
        true
    }

    pub fn pop_char(&mut self) -> bool {
        if self.len == 0 {
            return false;
        }
        let mut n = self.len as usize - 1;
        while n > 0 && (self.buf[n] & 0xC0) == 0x80 {
            n -= 1;
        }
        self.len = n as u8;
        true
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_str(&self) -> &str {
        let n = (self.len as usize).min(self.buf.len());
        core::str::from_utf8(&self.buf[..n]).unwrap_or("")
    }
}

#[derive(Clone, Copy)]
pub enum TerminalCommand {
    Open,
    Close,
    CloseSilent,
    Toggle,
}

#[derive(Clone, Copy)]
pub enum AudioCommand {
    Init,
    Status,
    Volume(u8),
    Mute(bool),
    Amp(bool),
    Beep { freq_hz: u16, duration_ms: u16 },
    Test,
    PlayPsram { offset: u32, len: u32 },
    Stop,
    VideoStart {
        sample_rate: u32,
        channels: u16,
        bits_per_sample: u16,
    },
    VideoPcm {
        offset: u32,
        len: u32,
    },
    VideoPause(bool),
    VideoFlush,
    /// Puente síncrono de streaming PCM para `/bin` (`IFACE_AUDIO` v2, 0 heap).
    AppPcmSync,
}

#[derive(Clone, Copy)]
pub struct VideoPlayRequest {
    pub target: FsStr<96>,
    pub looping: bool,
}

pub enum VideoCommand {
    Play(Box<VideoPlayRequest>),
    Pause,
    Resume,
    TogglePause,
    Stop,
    /// Salto relativo (`+10`, `-5`, `absolute: false`) o absoluto (`30`, `1:30`, `absolute: true`).
    Seek { seconds: i32, absolute: bool },
    Status,
}

pub enum Event {
    BootComplete,
    Tick(u32),
    MemoryReportRequested,
    SerialByte(u8),
    Led(LedAction),
    PowerButtonPressed,
    I2c(I2cCommand),
    Expander(ExpanderCommand),
    ExpanderEvent(ExpanderEvent),
    Psram(PsramCommand),
    Rtc(RtcCommand),
    Imu(ImuCommand),
    Power(PowerCommand),
    Touch(TouchCommand),
    Display(DisplayCommand),
    Compositor(CompositorCommand),
    Telemetry(Telemetry),
    Dashboard(DashboardCommand),
    DisplayEvent(DisplayEvent),
    FastTick,
    MediaTick,
    TouchIrq,
    TouchFrame(TouchFrame),
    Terminal(TerminalCommand),
    RunCommand(CommandLine),
    Smp(SmpCommand),
    Core1Done(Core1Result),
    Sd(SdCommand),
    Fs(Box<FsCommand>),
    /// Despacho síncrono de `FdTable` sin asignación en heap (`kernel::runtime::fs_sync`).
    FsSync,
    /// Aborta una escritura en streaming (`StreamAbort`) sin asignación en heap.
    FsStreamAbort,
    Arbiter(ArbiterCommand),
    C6(C6Command),
    Wifi(WifiCommand),
    Net(NetCommand),
    Audio(AudioCommand),
    AudioDmaEof,
    SdioIrq,
    ConsoleLogUpdated,
    Video(VideoCommand),
}

// Garantizar en compilación que `Event` se mantenga compacto (<= 72 B) para el ring estático (C1-05)
const _: () = assert!(core::mem::size_of::<Event>() <= 72);

/// Máscara de bits para filtrar qué familias de eventos recibe cada `Slice` (`C1-06`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventMask(pub u64);

#[allow(dead_code)]
impl EventMask {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self(u64::MAX);

    pub const BOOT_COMPLETE: Self = Self(1 << 0);
    pub const TICK: Self = Self(1 << 1);
    pub const MEMORY_REPORT: Self = Self(1 << 2);
    pub const SERIAL_BYTE: Self = Self(1 << 3);
    pub const LED: Self = Self(1 << 4);
    pub const POWER_BUTTON: Self = Self(1 << 5);
    pub const I2C: Self = Self(1 << 6);
    pub const EXPANDER: Self = Self(1 << 7);
    pub const EXPANDER_EVENT: Self = Self(1 << 8);
    pub const PSRAM: Self = Self(1 << 9);
    pub const RTC: Self = Self(1 << 10);
    pub const IMU: Self = Self(1 << 11);
    pub const POWER: Self = Self(1 << 12);
    pub const TOUCH: Self = Self(1 << 13);
    pub const DISPLAY: Self = Self(1 << 14);
    pub const TELEMETRY: Self = Self(1 << 15);
    pub const DASHBOARD: Self = Self(1 << 16);
    pub const DISPLAY_EVENT: Self = Self(1 << 17);
    pub const FAST_TICK: Self = Self(1 << 18);
    pub const MEDIA_TICK: Self = Self(1 << 19);
    pub const TOUCH_FRAME: Self = Self(1 << 20);
    pub const TERMINAL: Self = Self(1 << 21);
    pub const RUN_COMMAND: Self = Self(1 << 22);
    pub const SMP: Self = Self(1 << 23);
    pub const CORE1_DONE: Self = Self(1 << 24);
    pub const SD: Self = Self(1 << 25);
    pub const FS: Self = Self(1 << 26);
    pub const ARBITER: Self = Self(1 << 27);
    pub const C6: Self = Self(1 << 28);
    pub const WIFI: Self = Self(1 << 29);
    pub const NET: Self = Self(1 << 30);
    pub const AUDIO: Self = Self(1 << 31);
    pub const VIDEO: Self = Self(1 << 32);
    pub const TOUCH_IRQ: Self = Self(1 << 33);
    pub const AUDIO_DMA_EOF: Self = Self(1 << 34);
    pub const SDIO_IRQ: Self = Self(1 << 35);
    pub const CONSOLE_LOG: Self = Self(1 << 36);
    pub const COMPOSITOR: Self = Self(1 << 37);

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }
}

impl Event {
    #[inline]
    pub const fn mask(&self) -> EventMask {
        match self {
            Event::BootComplete => EventMask::BOOT_COMPLETE,
            Event::Tick(_) => EventMask::TICK,
            Event::MemoryReportRequested => EventMask::MEMORY_REPORT,
            Event::SerialByte(_) => EventMask::SERIAL_BYTE,
            Event::Led(_) => EventMask::LED,
            Event::PowerButtonPressed => EventMask::POWER_BUTTON,
            Event::I2c(_) => EventMask::I2C,
            Event::Expander(_) => EventMask::EXPANDER,
            Event::ExpanderEvent(_) => EventMask::EXPANDER_EVENT,
            Event::Psram(_) => EventMask::PSRAM,
            Event::Rtc(_) => EventMask::RTC,
            Event::Imu(_) => EventMask::IMU,
            Event::Power(_) => EventMask::POWER,
            Event::Touch(_) => EventMask::TOUCH,
            Event::Display(_) => EventMask::DISPLAY,
            Event::Compositor(_) => EventMask::COMPOSITOR,
            Event::Telemetry(_) => EventMask::TELEMETRY,
            Event::Dashboard(_) => EventMask::DASHBOARD,
            Event::DisplayEvent(_) => EventMask::DISPLAY_EVENT,
            Event::FastTick => EventMask::FAST_TICK,
            Event::MediaTick => EventMask::MEDIA_TICK,
            Event::TouchIrq => EventMask::TOUCH_IRQ,
            Event::TouchFrame(_) => EventMask::TOUCH_FRAME,
            Event::Terminal(_) => EventMask::TERMINAL,
            Event::RunCommand(_) => EventMask::RUN_COMMAND,
            Event::Smp(_) => EventMask::SMP,
            Event::Core1Done(_) => EventMask::CORE1_DONE,
            Event::Sd(_) => EventMask::SD,
            Event::Fs(_) | Event::FsSync | Event::FsStreamAbort => EventMask::FS,
            Event::Arbiter(_) => EventMask::ARBITER,
            Event::C6(_) => EventMask::C6,
            Event::Wifi(_) => EventMask::WIFI,
            Event::Net(_) => EventMask::NET,
            Event::Audio(_) => EventMask::AUDIO,
            Event::AudioDmaEof => EventMask::AUDIO_DMA_EOF,
            Event::SdioIrq => EventMask::SDIO_IRQ,
            Event::ConsoleLogUpdated => EventMask::CONSOLE_LOG,
            Event::Video(_) => EventMask::VIDEO,
        }
    }
}
