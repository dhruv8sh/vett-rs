//! Real clock, id generator, system load, sleep inhibitor and desktop notifier.

pub mod inhibit;
pub mod notify;
pub mod processes;

pub use processes::SysProcesses;

use std::sync::Mutex;

use sysinfo::{MemoryRefreshKind, RefreshKind, System};
use uuid::Uuid;
use vett_core::Timestamp;
use vett_core::build::LoadSnapshot;
use vett_core::ports::{Clock, IdGen, SystemLoad};

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

pub struct UuidV7Ids;

impl IdGen for UuidV7Ids {
    fn new_uuid(&self) -> Uuid {
        Uuid::now_v7()
    }
}

/// Live CPU count, 1-minute load average and available memory.
pub struct SysinfoLoad {
    /// `None` when the platform cannot report memory; guards then never hold builds back.
    system: Mutex<Option<System>>,
    cpus: usize,
}

impl SysinfoLoad {
    pub fn new() -> Self {
        let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        Self {
            system: Mutex::new(
                System::new_with_specifics(
                    RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
                )
                .ok(),
            ),
            cpus,
        }
    }
}

impl Default for SysinfoLoad {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemLoad for SysinfoLoad {
    fn snapshot(&self) -> LoadSnapshot {
        let mut system = self
            .system
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let free_mem = system.as_mut().map_or(u64::MAX, |system| {
            system.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
            system.available_memory()
        });
        LoadSnapshot {
            cpus: self.cpus,
            load1: System::load_average().map_or(0.0, |load| load.one),
            free_mem,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_time_ordered() {
        let a = UuidV7Ids.new_uuid();
        let b = UuidV7Ids.new_uuid();
        assert!(a < b);
        assert_eq!(a.get_version_num(), 7);
    }

    #[test]
    fn load_snapshot_is_plausible() {
        let snap = SysinfoLoad::new().snapshot();
        assert!(snap.cpus >= 1);
        assert!(snap.load1 >= 0.0);
        assert!(snap.free_mem > 0);
    }
}
