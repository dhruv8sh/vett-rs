//! How far a request may reach whatever the package may do: a paired phone's scope.

use serde::Serialize;

use crate::caps::Caps;
use crate::effect::Effect;

/// Ordered from the least to everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reach {
    /// Nothing that changes anything, not even its preview.
    Read,
    /// Changes too, but starts nothing on this computer.
    Change,
    /// Coding agents and plugins too. Builds and programs run any command: never.
    Launch,
    /// The person at this computer.
    #[default]
    Everything,
}

impl Reach {
    /// Whether a primitive with these `caps` and `effect` may run.
    pub fn allows(self, caps: Caps, effect: Effect) -> bool {
        let starts = effect == Effect::External && !(caps - Caps::UI).is_empty();
        match self {
            Reach::Read => !effect.mutates(),
            Reach::Change => !starts,
            Reach::Launch => !starts || !caps.intersects(Caps::BUILD | Caps::EXEC),
            Reach::Everything => true,
        }
    }

    /// `caps` without what no paired device has: `exec` also guards the settings that name
    /// programs to run.
    pub fn limit(self, caps: Caps) -> Caps {
        match self {
            Reach::Everything => caps,
            _ => caps - Caps::EXEC,
        }
    }

    /// Why `primitive` is refused, for the person holding the phone.
    pub fn refusal(self, primitive: &str) -> String {
        match self {
            Reach::Read => format!(
                "this device may only read, and `{primitive}` changes something; pair it with \
                 `vett device pair --write` to act"
            ),
            Reach::Change => format!(
                "this device may not start work on the computer (`{primitive}`); pair it with \
                 `vett device pair --launch`"
            ),
            Reach::Launch | Reach::Everything => {
                format!("`{primitive}` runs only from the computer itself")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_step_allows_what_the_one_before_does_and_more() {
        use Reach::{Change, Everything, Launch, Read};
        let cases = [
            ("task.list", Caps::STORE_READ, Effect::Read, Read),
            ("task.set_status", Caps::STORE_WRITE, Effect::Write, Change),
            ("notify.send", Caps::UI, Effect::External, Change),
            ("build.cancel", Caps::BUILD, Effect::Destructive, Change),
            (
                "review.post",
                Caps::FORGE_WRITE | Caps::STORE_WRITE,
                Effect::Destructive,
                Change,
            ),
            (
                "review.start",
                Caps::AGENT | Caps::STORE_WRITE,
                Effect::External,
                Launch,
            ),
            ("plugin.x.y", Caps::PLUGIN, Effect::External, Launch),
            ("build.submit", Caps::BUILD, Effect::External, Everything),
            ("exec.run", Caps::EXEC, Effect::External, Everything),
        ];
        for (name, caps, effect, least) in cases {
            for reach in [Read, Change, Launch, Everything] {
                assert_eq!(
                    reach.allows(caps, effect),
                    reach >= least,
                    "{name} {reach:?}"
                );
            }
        }
    }

    #[test]
    fn only_the_computer_keeps_exec() {
        let caps = Caps::EXEC | Caps::STORE_WRITE;
        assert_eq!(Reach::Everything.limit(caps), caps);
        assert_eq!(Reach::Launch.limit(caps), Caps::STORE_WRITE);
    }
}
