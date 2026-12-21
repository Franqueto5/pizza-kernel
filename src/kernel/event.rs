pub use crate::gfx::Orientation;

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
    WhoAmI,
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
    SavePsram { path: FsStr<96>, offset: u32, len: u32 },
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
pub enum WifiCommand {
    Mac,
    Scan,
    Connect { ssid: FsStr<32>, pwd: FsStr<48> },
    Disconnect,
    Status,
}

#[derive(Clone, Copy)]
pub enum NetCommand {
    Status,
    Dhcp,
    Ping([u8; 4]),
    Dns(FsStr<48>),
    Wget {
        host: FsStr<48>,
        port: u16,
        url_path: FsStr<128>,
        dst_path: FsStr<96>,
    },
    StreamAck { ok: bool },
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

#[derive(Clone, Copy, Debug)]
pub struct TouchFrame {
    pub count: u8,
    pub points: [TouchPoint; 3],
}

impl TouchFrame {
    pub fn points(&self) -> &[TouchPoint] {
        &self.points[..usize::from(self.count).min(3)]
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

#[derive(Clone, Copy)]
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
    ShowImage { raw_offset: u32, raw_len: u32 },
    ShowVideoFrame { width: u16, height: u16, rgb_offset: u32 },
}

#[derive(Clone, Copy)]
pub enum DisplayEvent {
    Ready,
}

#[derive(Clone, Copy)]
pub enum SmpCommand {
    Status,
    Ping,
    Bench,
    Bg(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Core1Job {
    BackgroundWork = 1,
    Custom = 2,
}

impl Core1Job {
    #[allow(dead_code)]
    pub const fn from_u32(v: u32) -> Option<Self> {
        match v {
            1 => Some(Self::BackgroundWork),
            2 => Some(Self::Custom),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Core1Result {
    pub job: Core1Job,
    pub value: u32,
    pub elapsed_us: u32,
}

#[derive(Clone, Copy)]
pub struct CommandLine {
    pub buf: [u8; 64],
    pub len: u8,
}

#[derive(Clone, Copy, Default)]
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
}

#[derive(Clone, Copy)]
pub enum VideoCommand {
    Play { target: FsStr<96>, looping: bool },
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
    ToggleHeartbeat,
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
    Telemetry(Telemetry),
    Dashboard(DashboardCommand),
    DisplayEvent(DisplayEvent),
    FastTick,
    MediaTick,
    TouchFrame(TouchFrame),
    Terminal(TerminalCommand),
    RunCommand(CommandLine),
    Smp(SmpCommand),
    Core1Done(Core1Result),
    Sd(SdCommand),
    Fs(FsCommand),
    Arbiter(ArbiterCommand),
    C6(C6Command),
    Wifi(WifiCommand),
    Net(NetCommand),
    Audio(AudioCommand),
    Video(VideoCommand),
}