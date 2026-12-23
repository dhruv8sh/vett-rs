//! Draws the components of a package without vett, for tests.

use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use crate::frames::Frames;
use crate::protocol::{Error, FrameReply, FrameRequest};
use crate::runtime::{Host, Package};

/// A package in this process. What it asks of vett is never answered.
pub struct Local<P> {
    package: P,
    frames: Frames,
    host: Host,
}

impl<P: Package> Local<P> {
    pub fn new(package: P) -> Self {
        Self {
            package,
            frames: Frames::default(),
            host: Host::new(
                Arc::new(Mutex::new(Box::new(std::io::sink()))),
                Arc::new(Mutex::new(Some(HashMap::new()))),
                Arc::new(AtomicU64::new(1)),
                0,
            ),
        }
    }

    /// Answers `req` as the running package would.
    pub fn frame(&self, req: FrameRequest) -> Result<FrameReply, Error> {
        self.frames.draw(&self.package, &self.host, req)
    }
}
