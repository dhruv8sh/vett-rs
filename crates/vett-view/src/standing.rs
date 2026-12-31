//! What an app says of the daemon beside "connected".

use vett_api::StatusDto;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Standing {
    /// The newer vett there is, such as `0.4.2`.
    pub update: Option<String>,
    /// vett was updated, and the daemon restarts on it once it has nothing to do.
    pub restarts: bool,
    /// Why the machine is kept awake, while it is.
    pub awake: Option<String>,
}

impl From<&StatusDto> for Standing {
    fn from(s: &StatusDto) -> Self {
        let why = || s.keep_awake.reason.clone().unwrap_or_else(|| "busy".into());
        Self {
            update: s.update.as_ref().map(|u| u.latest.clone()),
            restarts: s.restart_pending,
            awake: s.keep_awake.active.then(why),
        }
    }
}

impl Standing {
    /// The new version, or the restart that brings it: a few words, and what they mean.
    pub fn version(&self) -> Option<(String, String)> {
        if self.restarts {
            let why = "vett was updated: its daemon restarts once nothing runs in it. \
                       `vett daemon restart` does it now.";
            return Some(("restart pending".into(), why.into()));
        }
        let new = self.update.as_ref()?;
        let how = format!("vett {new} is out: `vett update` installs it.");
        Some((format!("vett {new}"), how))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_restart_comes_before_a_newer_version() {
        let mut s = Standing::default();
        assert_eq!(s.version(), None);
        s.update = Some("9.9.9".into());
        let (label, how) = s.version().unwrap();
        assert_eq!(label, "vett 9.9.9");
        assert!(how.contains("`vett update`"), "{how}");
        s.restarts = true;
        assert_eq!(s.version().unwrap().0, "restart pending");
    }
}
