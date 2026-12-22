/// Señalización lock-free de interrupciones DMA/SDIO (AHB-GDMA I2S0 OUT_EOF y SDHOST Slot 1)
/// hacia el bucle del kernel, manteniendo `kernel.rs` (Capa 1) desacoplado de `drivers/` (Capa 2).

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static AUDIO_EOF_PENDING: AtomicBool = AtomicBool::new(false);
static AUDIO_EOF_IRQS: AtomicU32 = AtomicU32::new(0);

static SDIO_IRQ_PENDING: AtomicBool = AtomicBool::new(false);
static SDIO_IRQS: AtomicU32 = AtomicU32::new(0);

#[inline]
pub fn notify_audio_eof() {
    AUDIO_EOF_IRQS.fetch_add(1, Ordering::Relaxed);
    AUDIO_EOF_PENDING.store(true, Ordering::Release);
}

#[inline]
pub fn clear_audio_eof() {
    AUDIO_EOF_PENDING.store(false, Ordering::Release);
}

#[inline]
pub fn has_audio_eof_pending() -> bool {
    AUDIO_EOF_PENDING.load(Ordering::Acquire)
}

#[inline]
pub fn take_audio_eof() -> bool {
    AUDIO_EOF_PENDING.swap(false, Ordering::Acquire)
}

#[inline]
pub fn audio_eof_irqs() -> u32 {
    AUDIO_EOF_IRQS.load(Ordering::Relaxed)
}

#[inline]
pub fn notify_sdio_irq() {
    SDIO_IRQS.fetch_add(1, Ordering::Relaxed);
    SDIO_IRQ_PENDING.store(true, Ordering::Release);
}

#[inline]
pub fn clear_sdio_irq() {
    SDIO_IRQ_PENDING.store(false, Ordering::Release);
}

#[inline]
pub fn has_sdio_irq_pending() -> bool {
    SDIO_IRQ_PENDING.load(Ordering::Acquire)
}

#[inline]
pub fn take_sdio_irq() -> bool {
    SDIO_IRQ_PENDING.swap(false, Ordering::Acquire)
}

#[inline]
pub fn sdio_irqs() -> u32 {
    SDIO_IRQS.load(Ordering::Relaxed)
}
