#![no_std]
#![no_main]

extern crate alloc;

mod abi;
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
    gpio::RgbLed,
    i2c::I2cBus,
    sd::SdCard,
    sensors::{Imu, Power, Rtc},
    touch::Touch,
};
use kernel::{Kernel, arbiter::Arbiter};
use platform::{
    boot,
    console,
    gpio_irq,
    memory,
    psram::PsramController,
    smp,
    system::System,
    timer,
    usb_rx,
};
use services::{
    compositor::Compositor,
    dashboard::Dashboard,
    screen::ScreenManager,
    shell::Shell,
    sysmon::{MemoryMonitor, PsramMonitor, RuntimeBridge, SmpMonitor},
    terminal::Terminal,
};
use esp_hal::interrupt::software::SoftwareInterruptControl;
use esp_hal::system::CpuControl;

#[esp_hal::main]
fn main() -> ! {
    let sys = System::init();
    memory::init();
    abi::init_board_pins();
    abi::init_fs_backend();
    drivers::i2c::register_abi_devices();
    drivers::gpio::register_abi_device();
    drivers::uart1::register_abi_device();
    // --- UART1 / RS-485 (EXPERIMENTAL, NO PROBADO — DESCONECTADO POR DEFECTO) ---
    // Para conectarlo, elegí 2 pines PIN_FREE (ej. GPIO24=TX, GPIO25=RX) y opcionalmente
    // un pin DE/RE para RS-485 (ej. Some(26)), y descomentá este bloque:
    // if let Ok(u1) = esp_hal::uart::Uart::new(sys.peripherals.UART1, esp_hal::uart::Config::default()) {
    //     drivers::uart1::attach(u1.with_tx(sys.peripherals.GPIO24).with_rx(sys.peripherals.GPIO25), None);
    // }
    media::register_hw_jpeg(drivers::hw_jpeg::media_decode_hook);

    console::info!(
        "boot",
        "{} v{} iniciado",
        boot::project_name(),
        boot::version()
    );
    console::info!("system", "Hardware base y SYSTIMER activos");
    timer::init(sys.peripherals.TIMG0, 25);
    console::info!("timer", "TIMG0 activo (Idle 25 ms / MediaTick 5 ms bajo demanda / Tick 1 Hz)");

    usb_rx::init(sys.peripherals.USB_DEVICE);
    let sw_ints = SoftwareInterruptControl::new(sys.peripherals.SW_INTERRUPT);
    let mut cpu_control = CpuControl::new(sys.peripherals.CPU_CTRL);
    let _core1 = smp::start_core1(
        &mut cpu_control,
        sw_ints.software_interrupt0,
        sw_ints.software_interrupt1,
    );
    gpio_irq::init(sys.peripherals.IO_MUX, sys.peripherals.GPIO3, sys.peripherals.GPIO16);
    console::info!("shell", "Interrupcion RX de USB-Serial-JTAG activa");

    let mut kernel = Kernel::new();
    kernel.set_exec_hook(abi::exec_elf_request);
    kernel.register(MemoryMonitor);
    kernel.register(Shell::new());
    kernel.register(RgbLed::new(
        sys.peripherals.GPIO22,
        sys.peripherals.GPIO36,
        sys.peripherals.GPIO23,
    ));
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
    kernel.register(Touch::new());
    kernel.register(Power::new(
        sys.peripherals.GPIO17,
        sys.peripherals.GPIO18,
        sys.peripherals.GPIO4,
        sys.peripherals.GPIO15,
    ));
    kernel.register(PsramMonitor::new(PsramController::new(sys.peripherals.PSRAM)));
    kernel.register(Display::new(
        sys.peripherals.MIPI_DSI,
        sys.peripherals.VDMA_CH0,
    ));
    kernel.register(Compositor::new());
    kernel.register(Dashboard::new());
    kernel.register(ScreenManager::new());
    kernel.register(Terminal::new());
    kernel.register(SmpMonitor);
    kernel.register(RuntimeBridge::new());
    kernel.register(Audio::new(
        sys.peripherals.DMA_CH0,
        sys.peripherals.GPIO33,
        sys.peripherals.GPIO32,
        sys.peripherals.GPIO31,
        sys.peripherals.GPIO30,
    ));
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
    kernel.run();
}
