//! Every program the launcher starts runs on this machine as it is.

use super::{BinaryTranslation, TranslationInstall};
use std::path::Path;

pub struct NullBinaryTranslation;

impl BinaryTranslation for NullBinaryTranslation {
    fn name(&self) -> &'static str {
        ""
    }

    fn needs_install(&self, _program: &Path) -> bool {
        false
    }

    fn install(&self) -> TranslationInstall {
        TranslationInstall::Failed("this system has no binary translation".to_owned())
    }

    fn is_foreign_program_error(&self, _error: &std::io::Error) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_without_a_translation_never_asks_for_one() {
        let program = Path::new("steamcmd");

        assert!(!NullBinaryTranslation.needs_install(program));
        assert!(!NullBinaryTranslation.is_foreign_program_error(&std::io::Error::other("x")));
    }
}
