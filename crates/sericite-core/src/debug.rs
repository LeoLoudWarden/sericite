#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugPosition {
    pub line: u32,
    pub path: Option<String>,
}

impl DebugPosition {
    pub fn new(line: u32, path: Option<String>) -> Self {
        Self { line, path }
    }
}
