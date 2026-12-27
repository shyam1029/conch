//! A command's block as it shows on screen: what a renderer needs to draw it. The session works
//! them out from the shell's marks (see [`crate::SemanticEvent`]).

/// How a command is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockStatus {
    /// Still running.
    Running,
    /// Finished with exit status 0.
    Succeeded,
    /// Finished with another exit status.
    Failed,
    /// Finished, and the shell didn't say how.
    Finished,
}

/// One command's rows in the viewport (0 is the top visible row).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandBlock {
    /// The first visible row of the block.
    pub top: u16,
    /// The last visible row of the block.
    pub bottom: u16,
    /// `top` is the prompt's row (not cut off above the viewport).
    pub prompt_visible: bool,
    /// `None` for a prompt that hasn't run anything yet.
    pub status: Option<BlockStatus>,
    /// How long it took, for a finished one worth showing.
    pub duration: Option<String>,
}
