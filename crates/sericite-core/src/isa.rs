use crate::heap::Handle;

pub const CODE_OVERHEAD_BYTES: u64 = 64;
pub const INSTRUCTION_BYTES: u64 = 16;
pub const CONSTANT_SLOT_BYTES: u64 = 8;
pub const VARIABLE_SLOT_BYTES: u64 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instruction {
    LoadConst { dst: u32, constant: u32 },
    Move { dst: u32, src: u32 },
    Add { dst: u32, left: u32, right: u32 },
    Return,
}

#[derive(Debug)]
pub struct CodeUnit {
    pub instructions: Vec<Instruction>,
    pub constants: Vec<Handle>,
    pub variables: Vec<String>,
    pub register_count: u32,
}
