use core::sync::atomic::{AtomicU32, Ordering};

use crate::kernel::{ArbiterCommand, Event, EventBus, EventMask, Slice};
use crate::platform::{console, system};

/// Recursos compartidos administrados por la máquina de estados del kernel.
/// Base directa del futuro scheduler (suspender/despertar tareas según disponibilidad).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum ResourceId {
    /// Controlador físico SDHOST compartido entre Slot 0 (microSD) y Slot 1 (ESP32-C6).
    SdHostBus = 0,
    /// Permiso exclusivo de escritura en microSD / FAT32 (Core 0, Core 1 o futuro C6).
    SdWrite = 1,
}

impl ResourceId {
    pub const COUNT: usize = 2;

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SdHostBus => "SDHOST_BUS",
            Self::SdWrite => "SD_WRITE",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
#[allow(dead_code)]
pub enum Owner {
    None = 0,
    Core0Sd = 1,
    Core0C6 = 2,
    Core1 = 3,
    EspC6 = 4,
    Admin = 5,
}

impl Owner {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Core0Sd,
            2 => Self::Core0C6,
            3 => Self::Core1,
            4 => Self::EspC6,
            5 => Self::Admin,
            _ => Self::None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "-",
            Self::Core0Sd => "Core0:SD",
            Self::Core0C6 => "Core0:C6",
            Self::Core1 => "Core1",
            Self::EspC6 => "ESP32-C6",
            Self::Admin => "Admin",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
#[allow(dead_code)]
pub enum Access {
    None = 0,
    BusSlot0 = 1,
    BusSlot1 = 2,
    WriteExclusive = 3,
    AdminLock = 4,
}

impl Access {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::BusSlot0,
            2 => Self::BusSlot1,
            3 => Self::WriteExclusive,
            4 => Self::AdminLock,
            _ => Self::None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "-",
            Self::BusSlot0 => "SLOT0",
            Self::BusSlot1 => "SLOT1",
            Self::WriteExclusive => "WRITE",
            Self::AdminLock => "LOCKED",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ResourceState {
    Idle = 0,
    Held = 1,
    Locked = 2,
}

impl ResourceState {
    const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Held,
            2 => Self::Locked,
            _ => Self::Idle,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "IDLE",
            Self::Held => "HELD",
            Self::Locked => "LOCKED",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum ArbiterError {
    Busy { holder: Owner, access: Access },
    Locked { holder: Owner },
}

// Empaquetado atómico (32 bits): [epoch:8 | access:8 | owner:8 | state:8]
const fn pack(state: ResourceState, owner: Owner, access: Access, epoch: u8) -> u32 {
    (state as u32)
        | ((owner as u32) << 8)
        | ((access as u32) << 16)
        | ((epoch as u32) << 24)
}

const fn unpack(word: u32) -> (ResourceState, Owner, Access, u8) {
    (
        ResourceState::from_u8((word & 0xFF) as u8),
        Owner::from_u8(((word >> 8) & 0xFF) as u8),
        Access::from_u8(((word >> 16) & 0xFF) as u8),
        ((word >> 24) & 0xFF) as u8,
    )
}

struct ResourceSlot {
    state: AtomicU32,
    grants: AtomicU32,
    contentions: AtomicU32,
    denials: AtomicU32,
}

impl ResourceSlot {
    const fn new() -> Self {
        Self {
            state: AtomicU32::new(0),
            grants: AtomicU32::new(0),
            contentions: AtomicU32::new(0),
            denials: AtomicU32::new(0),
        }
    }
}

static SLOTS: [ResourceSlot; ResourceId::COUNT] = [ResourceSlot::new(), ResourceSlot::new()];

/// Permiso RAII: al salir de scope devuelve automáticamente el recurso a `IDLE`.
#[must_use = "El ResourceLease libera el recurso al descartarse; guardalo mientras dure la operacion"]
pub struct ResourceLease {
    resource: ResourceId,
    expected_word: u32,
}

impl Drop for ResourceLease {
    fn drop(&mut self) {
        let slot = &SLOTS[self.resource as usize];
        let (_, _, _, epoch) = unpack(self.expected_word);
        let idle = pack(
            ResourceState::Idle,
            Owner::None,
            Access::None,
            epoch.wrapping_add(1),
        );
        let _ = slot.state.compare_exchange(
            self.expected_word,
            idle,
            Ordering::Release,
            Ordering::Relaxed,
        );
    }
}

/// Verificación de solo lectura (pre-flight) sin adquirir ni modificar el estado del recurso.
pub fn check_available(resource: ResourceId) -> Result<(), ArbiterError> {
    let slot = &SLOTS[resource as usize];
    let cur = slot.state.load(Ordering::Acquire);
    let (st, holder, cur_access, _) = unpack(cur);
    match st {
        ResourceState::Idle => Ok(()),
        ResourceState::Held => Err(ArbiterError::Busy {
            holder,
            access: cur_access,
        }),
        ResourceState::Locked => Err(ArbiterError::Locked { holder }),
    }
}

/// Transición atómica única: `IDLE -> HELD(owner, access)`.
pub fn try_acquire(
    resource: ResourceId,
    owner: Owner,
    access: Access,
) -> Result<ResourceLease, ArbiterError> {
    let slot = &SLOTS[resource as usize];
    let cur = slot.state.load(Ordering::Acquire);
    let (st, holder, cur_access, epoch) = unpack(cur);
    match st {
        ResourceState::Idle => {
            let next = pack(ResourceState::Held, owner, access, epoch.wrapping_add(1));
            match slot
                .state
                .compare_exchange(cur, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => {
                    slot.grants.fetch_add(1, Ordering::Relaxed);
                    Ok(ResourceLease {
                        resource,
                        expected_word: next,
                    })
                }
                Err(actual) => {
                    slot.contentions.fetch_add(1, Ordering::Relaxed);
                    let (ast, aholder, aaccess, _) = unpack(actual);
                    if ast == ResourceState::Locked {
                        slot.denials.fetch_add(1, Ordering::Relaxed);
                        Err(ArbiterError::Locked { holder: aholder })
                    } else {
                        Err(ArbiterError::Busy {
                            holder: aholder,
                            access: aaccess,
                        })
                    }
                }
            }
        }
        ResourceState::Held => {
            slot.denials.fetch_add(1, Ordering::Relaxed);
            Err(ArbiterError::Busy {
                holder,
                access: cur_access,
            })
        }
        ResourceState::Locked => {
            slot.denials.fetch_add(1, Ordering::Relaxed);
            Err(ArbiterError::Locked { holder })
        }
    }
}

/// Adquiere un recurso esperando brevemente si otro núcleo/slot lo está usando (bus HW).
pub fn acquire_spin(
    resource: ResourceId,
    owner: Owner,
    access: Access,
    timeout_ms: u64,
) -> Result<ResourceLease, ArbiterError> {
    let t0 = system::uptime_ms();
    loop {
        match try_acquire(resource, owner, access) {
            Ok(lease) => return Ok(lease),
            Err(e @ ArbiterError::Locked { .. }) => return Err(e),
            Err(e @ ArbiterError::Busy { .. }) => {
                if system::uptime_ms().saturating_sub(t0) >= timeout_ms {
                    return Err(e);
                }
                core::hint::spin_loop();
            }
        }
    }
}

/// Bloquea administrativamente un recurso (`IDLE -> LOCKED`), denegando permisos nuevos.
pub fn lock_resource(resource: ResourceId, owner: Owner) -> Result<(), ArbiterError> {
    let slot = &SLOTS[resource as usize];
    let cur = slot.state.load(Ordering::Acquire);
    let (st, holder, access, epoch) = unpack(cur);
    match st {
        ResourceState::Idle => {
            let next = pack(
                ResourceState::Locked,
                owner,
                Access::AdminLock,
                epoch.wrapping_add(1),
            );
            slot.state
                .compare_exchange(cur, next, Ordering::AcqRel, Ordering::Acquire)
                .map(|_| ())
                .map_err(|actual| {
                    let (_, h, a, _) = unpack(actual);
                    ArbiterError::Busy { holder: h, access: a }
                })
        }
        ResourceState::Locked => Ok(()),
        ResourceState::Held => Err(ArbiterError::Busy { holder, access }),
    }
}

/// Libera un bloqueo administrativo (`LOCKED -> IDLE`).
pub fn unlock_resource(resource: ResourceId) {
    let slot = &SLOTS[resource as usize];
    let cur = slot.state.load(Ordering::Acquire);
    let (st, _, _, epoch) = unpack(cur);
    if st == ResourceState::Locked {
        let idle = pack(
            ResourceState::Idle,
            Owner::None,
            Access::None,
            epoch.wrapping_add(1),
        );
        let _ = slot
            .state
            .compare_exchange(cur, idle, Ordering::AcqRel, Ordering::Relaxed);
    }
}

pub fn log_status() {
    for res in [ResourceId::SdHostBus, ResourceId::SdWrite] {
        let slot = &SLOTS[res as usize];
        let (st, owner, access, epoch) = unpack(slot.state.load(Ordering::Acquire));
        console::info!(
            "arbiter",
            "{:<10} | estado={:<6} owner={:<8} modo={:<6} | grants={} cont={} deny={} ep={}",
            res.as_str(),
            st.as_str(),
            owner.as_str(),
            access.as_str(),
            slot.grants.load(Ordering::Relaxed),
            slot.contentions.load(Ordering::Relaxed),
            slot.denials.load(Ordering::Relaxed),
            epoch,
        );
    }
}

pub struct Arbiter;

impl Slice for Arbiter {
    fn name(&self) -> &'static str {
        "arbiter"
    }

    fn interests(&self) -> EventMask {
        EventMask::ARBITER
    }

    fn on_event(&mut self, event: &Event, _bus: &mut EventBus) {
        if let &Event::Arbiter(cmd) = event {
            match cmd {
                ArbiterCommand::Status => log_status(),
                ArbiterCommand::LockSdWrite => {
                    match lock_resource(ResourceId::SdWrite, Owner::Admin) {
                        Ok(()) => console::info!(
                            "arbiter",
                            "SD_WRITE -> LOCKED (escrituras en microSD bloqueadas)"
                        ),
                        Err(e) => console::warn!("arbiter", "No se pudo bloquear SD_WRITE: {:?}", e),
                    }
                }
                ArbiterCommand::UnlockSdWrite => {
                    unlock_resource(ResourceId::SdWrite);
                    console::info!(
                        "arbiter",
                        "SD_WRITE -> IDLE (escrituras en microSD habilitadas)"
                    );
                }
            }
        }
    }
}