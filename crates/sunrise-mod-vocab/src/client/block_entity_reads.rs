//! What this client draws of a few block entities: a sign's text and a piston's moving block.

/// A sign's text as this client has it (`SignBlockEntity.getFrontText`/`getBackText`): each
/// side's four `SignText` messages as plain text, empty for an empty line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// exhaustive: the game builds it with a literal; mods only read it
// no wire: a local client block-entity read.
pub struct SignLines {
    /// The front side's four lines, top first.
    pub front: [String; 4],
    /// The back side's four lines, top first.
    pub back: [String; 4],
}

/// A block a piston is moving, as this client animates it (`PistonMovingBlockEntity`).
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
// no wire: a local client block-entity read.
pub struct PistonMotion {
    /// How far the move has gone, 0..1 (`getProgress(1.0)`).
    pub progress: f32,
    /// Whether the piston is pushing out rather than pulling back (`isExtending`).
    pub extending: bool,
}
