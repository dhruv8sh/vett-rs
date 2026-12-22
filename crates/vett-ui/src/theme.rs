//! Color by role, never by value: the person's `theme.ron` and the frontend decide what each
//! role looks like, so a package fits every theme, light or dark. No widget takes a color.

/// A color role a widget's `tone` (or a canvas operation's `color`) may name. `theme.ron`
/// overrides each under `colors` by the same name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Highlights and keys.
    Accent,
    Info,
    Success,
    Warning,
    Danger,
    /// De-emphasised text.
    Muted,
}

impl Role {
    pub const ALL: [Role; 6] = [
        Role::Accent,
        Role::Info,
        Role::Success,
        Role::Warning,
        Role::Danger,
        Role::Muted,
    ];

    /// Its name in widget trees and in `theme.ron`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Role::Accent => "accent",
            Role::Info => "info",
            Role::Success => "success",
            Role::Warning => "warning",
            Role::Danger => "danger",
            Role::Muted => "muted",
        }
    }
}

impl From<Role> for serde_json::Value {
    fn from(role: Role) -> Self {
        role.name().into()
    }
}
