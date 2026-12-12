#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum DiagnosticSeverity {
    // No diagnostics are shown.
    Off,
    Error,
    Warning,
    Info,
    Hint,
}

impl DiagnosticSeverity {
    pub const fn into_lsp(self) -> Option<lsp_types::DiagnosticSeverity> {
        match self {
            DiagnosticSeverity::Off => None,
            DiagnosticSeverity::Error => Some(lsp_types::DiagnosticSeverity::ERROR),
            DiagnosticSeverity::Warning => Some(lsp_types::DiagnosticSeverity::WARNING),
            DiagnosticSeverity::Info => Some(lsp_types::DiagnosticSeverity::INFORMATION),
            DiagnosticSeverity::Hint => Some(lsp_types::DiagnosticSeverity::HINT),
        }
    }
}
