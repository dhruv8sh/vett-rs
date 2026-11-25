//! Real clock and id generator.

use trd_core::Timestamp;
use trd_core::ports::{Clock, IdGen};
use uuid::Uuid;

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
}
