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
    Set(DateTime),
}

#[derive(Clone, Copy)]
pub enum ImuCommand {
    Read,
    ToggleLive,
}

#[derive(Clone, Copy)]
pub enum PowerCommand {
    Status,
}

#[derive(Clone, Copy)]
pub enum TouchCommand {
    Init,
    Read,
    ToggleLive,
}

#[derive(Clone, Copy)]
pub enum DisplayCommand {
    Init,
    InitBist,
    Bars,
    Fill(u16),
    ToggleVpg,
    DumpRegs,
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
}