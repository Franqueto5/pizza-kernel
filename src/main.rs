#![no_std]
#![no_main]

extern crate alloc;

mod slices;

use alloc::vec::Vec;
use slices::{
    boot,
    console,
    memory,
    system::{self, System},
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

    let initial = memory::stats();
    console::info!(
        "memory",
        "Heap listo: {} bytes totales ({} usados, {} libres)",
        initial.total,
        initial.used,
        initial.free
    );
    
    {
        let mut buffer: Vec<u32> = Vec::with_capacity(128);
        for i in 0..128 {
            buffer.push(i);
        }
        let during = memory::stats();
        console::info!(
            "memory",
            "Test Vec<u32> (128 elems, suma {}): {} bytes usados, {} libres",
            buffer.iter().sum::<u32>(),
            during.used,
            during.free
        );
    }
    
    let after = memory::stats();
    console::info!(
        "memory",
        "Post-drop: {} bytes usados, {} libres",
        after.used,
        after.free
    );

    timer::init(sys.peripherals.TIMG0, 1000);
    console::info!("timer", "Interrupcion periodica de TIMG0 activa (1000 ms)");

    loop {
        if timer::take_tick() {
            let mem = memory::stats();
            console::info!(
                "kernel",
                "Tick #{} | heap libre: {} B",
                timer::ticks(),
                mem.free
            );
        }

        system::wait_for_interrupt();
    }
}