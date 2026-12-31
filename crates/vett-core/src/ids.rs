use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self)
            }
        }
    };
}

id_type!(
    /// Identifies a registered project.
    ProjectId
);

id_type!(
    /// Identifies a task (one branch + worktree).
    TaskId
);
id_type!(
    /// Identifies a build job in the build queue.
    BuildJobId
);
id_type!(
    /// Identifies a saved workflow.
    WorkflowId
);
id_type!(
    /// Identifies a task's run through a workflow.
    WorkflowRunId
);
id_type!(
    /// Identifies an agent review run of one pull request head.
    ReviewId
);
