//! One x64 instruction, decoded as the engine's `fnme_decode` decodes it (iced-x86): its length,
//! its flow control and the address it refers to (a near branch's or call's target, or a
//! RIP-relative memory operand's address).

use iced_x86::{Decoder, DecoderOptions, FlowControl};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Next,
    Branch,
    IndirectBranch,
    ConditionalBranch,
    Return,
    Call,
    IndirectCall,
    Other,
}

#[derive(Debug, Clone, Copy)]
pub struct Instruction {
    pub length: usize,
    pub flow: Flow,
    /// the target of a near branch or call, or the address of a RIP-relative operand; 0 otherwise
    pub target: u64,
    pub rip_relative: bool,
}

/// Decodes the instruction at the start of `code`, which is at address `ip`; `None` if the bytes
/// do not start with a whole valid instruction.
pub fn decode(code: &[u8], ip: u64) -> Option<Instruction> {
    let bytes = &code[..code.len().min(15)];
    let i = Decoder::with_ip(64, bytes, ip, DecoderOptions::NONE).decode();
    if i.is_invalid() {
        return None;
    }
    let flow = match i.flow_control() {
        FlowControl::Next => Flow::Next,
        FlowControl::UnconditionalBranch => Flow::Branch,
        FlowControl::IndirectBranch => Flow::IndirectBranch,
        FlowControl::ConditionalBranch => Flow::ConditionalBranch,
        FlowControl::Return => Flow::Return,
        FlowControl::Call => Flow::Call,
        FlowControl::IndirectCall => Flow::IndirectCall,
        _ => Flow::Other,
    };
    let rip_relative = i.is_ip_rel_memory_operand();
    Some(Instruction {
        length: i.len(),
        flow,
        target: if rip_relative { i.ip_rel_memory_address() } else { i.near_branch_target() },
        rip_relative,
    })
}
