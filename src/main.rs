#![no_std]
#![no_main]

mod slices;

use slices::{boot, console, system::System};

#[esp_hal::main]
fn main() -> ! {
    let sys = System::init();

    console::info!(
        "boot",
        "{} v{} iniciado",
        boot::project_name(),
        boot::version()
    );
    console::info!("system", "Hardware base y SYSTIMER activos");

    let mut tick: u32 = 0;

    loop {
        console::warn!("kernel", "Tick #{} — todo correcto.", tick);
        tick = tick.wrapping_add(1);
        sys.sleep_ms(1000);
    }
}