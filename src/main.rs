#![no_std]
#![no_main]

extern crate alloc;

mod drivers;
mod fs;
mod gfx;
mod kernel;
mod media;
mod net;
mod platform;
mod services;

use drivers::{
    audio::Audio,
    c6::EspC6,
    display::Display,
    expander::Expander,
    gpio::{self, PowerButton, RgbLed},
    i2c::I2cBus,
    sd::SdCard,
    sensors::{Imu, Power, Rtc},
    touch::Touch,
};
use kernel::{Kernel, arbiter::Arbiter};
use platform::{
    boot,
    console,
    memory::{self, MemoryMonitor},
    system::System,
    timer,
    psram::PsramManager,
    smp::{self, SmpMonitor},
};
use services::{
    dashboard::Dashboard,
    heartbeat::Heartbeat,
    screen::ScreenManager,
    shell::{self, Shell},
    terminal::Terminal,
};
use esp_hal::system::CpuControl;

#[esp_hal::main]
fn main() -> ! {
    let sys = System::init();
    memory::init();

    console::info!(
        "boot",
        "{} v{} iniciado",
        boot::project_name(),
        boot::version()
    );
    console::info!("system", "Hardware base y SYSTIMER activos");
    timer::init(sys.peripherals.TIMG0, 25);
    console::info!("timer", "TIMG0 activo (tick rapido 25 ms / 1 Hz)");

    shell::init(sys.peripherals.USB_DEVICE);
    let mut cpu_control = CpuControl::new(sys.peripherals.CPU_CTRL);
    let _core1 = smp::start_core1(&mut cpu_control);
    gpio::init_power_button(sys.peripherals.IO_MUX, sys.peripherals.GPIO3);
    console::info!("shell", "Interrupcion RX de USB-Serial-JTAG activa");

    let mut kernel = Kernel::new();
    kernel.register(MemoryMonitor);
    kernel.register(Heartbeat::new(5));
    kernel.register(Shell::new());
    kernel.register(RgbLed::new(
        sys.peripherals.GPIO22,
        sys.peripherals.GPIO36,
        sys.peripherals.GPIO23,
    ));
    kernel.register(PowerButton::new());
    kernel.register(I2cBus::new(
        sys.peripherals.I2C0,
        sys.peripherals.GPIO37,
        sys.peripherals.GPIO38,
        sys.peripherals.I2C1,
        sys.peripherals.GPIO20,
        sys.peripherals.GPIO21,
    ));
    kernel.register(Rtc);
    kernel.register(Imu::new());
    kernel.register(Expander::new(sys.peripherals.GPIO14));
    kernel.register(Touch::new(sys.peripherals.GPIO16));
    kernel.register(Power::new(
        sys.peripherals.GPIO17,
        sys.peripherals.GPIO18,
        sys.peripherals.GPIO4,
        sys.peripherals.GPIO15,
    ));
    kernel.register(PsramManager::new(sys.peripherals.PSRAM));
    kernel.register(Display::new(
        sys.peripherals.MIPI_DSI,
        sys.peripherals.VDMA_CH0,
    ));
    kernel.register(Dashboard::new());
    kernel.register(ScreenManager::new());
    kernel.register(Terminal::new());
    kernel.register(SmpMonitor);
    kernel.register(SdCard::new(
        sys.peripherals.GPIO43,
        sys.peripherals.GPIO44,
        sys.peripherals.GPIO39,
        sys.peripherals.GPIO40,
        sys.peripherals.GPIO41,
        sys.peripherals.GPIO42,
        sys.peripherals.GPIO45,
        sys.peripherals.GPIO46,
    ));
    kernel.register(Arbiter);
    kernel.register(EspC6::new(
        sys.peripherals.GPIO11,
        sys.peripherals.GPIO6,
        sys.peripherals.GPIO7,
        sys.peripherals.GPIO8,
        sys.peripherals.GPIO9,
        sys.peripherals.GPIO10,
        sys.peripherals.GPIO12,
        sys.peripherals.GPIO13,
        sys.peripherals.GPIO47,
        sys.peripherals.GPIO48,
    ));
    kernel.register(Audio::new(
        sys.peripherals.DMA_CH0,
        sys.peripherals.GPIO33,
        sys.peripherals.GPIO32,
        sys.peripherals.GPIO31,
        sys.peripherals.GPIO30,
    ));
    kernel.run();
}
