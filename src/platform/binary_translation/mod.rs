//! Running a program built for another processor, such as an Intel program on Apple silicon,
//! through the translation of the system.

mod null;

pub use null::NullBinaryTranslation;

use std::path::Path;

/// How an install of the translation ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TranslationInstall {
    Installed,
    /// The player closed the administrator prompt.
    Cancelled,
    Failed(String),
}

pub trait BinaryTranslation {
    /// The translation's own name, which the player sees before installing it.
    fn name(&self) -> &'static str;

    /// `program` runs on this machine only after the translation is installed.
    fn needs_install(&self, program: &Path) -> bool;

    /// Installs the translation, behind the administrator prompt of the system.
    fn install(&self) -> TranslationInstall;

    /// The start of a program failed because the system cannot run its processor.
    fn is_foreign_program_error(&self, error: &std::io::Error) -> bool;
}
