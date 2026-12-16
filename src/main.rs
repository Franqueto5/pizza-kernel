#![no_std]
#![no_main]

extern crate alloc;

mod kernel;
mod slices;

use kernel::Kernel;
use slices::{
    boot,
    console,
    heartbeat::Heartbeat,
    memory::{self, MemoryMonitor},
    system::System,
    timer,
};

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

    timer::init(sys.peripherals.TIMG0, 1000);
    console::info!("timer", "Interrupcion periodica de TIMG0 activa (1000 ms)");

    let mut kernel = Kernel::new();
    kernel.register(MemoryMonitor);
    kernel.register(Heartbeat::new(5));

    kernel.run();
}