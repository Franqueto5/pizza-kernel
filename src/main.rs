#![no_std]
#![no_main]

mod slices;

use slices::{
    boot,
    console,
    system::{self, System},
    timer,
};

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

    timer::init(sys.peripherals.TIMG0, 1000);
    console::info!("timer", "Interrupcion periodica de TIMG0 activa (1000 ms)");

    loop {
        if timer::take_tick() {
            console::info!("kernel", "Tick #{} recibido por interrupcion", timer::ticks());
        }

        system::wait_for_interrupt();
    }
}