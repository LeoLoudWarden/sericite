use crate::debug::DebugPosition;
use crate::error::ErrorFrame;
use crate::snapshot::{ErrorSnapshot, SafeValue, Snapshot};

const MAGIC: &[u8] = b"SCS1";

fn u32_bytes(output: &mut Vec<u8>, value: u32) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn u64_bytes(output: &mut Vec<u8>, value: u64) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn text(output: &mut Vec<u8>, value: &str) {
    u32_bytes(output, value.len() as u32);
    output.extend_from_slice(value.as_bytes());
}

fn optional_text(output: &mut Vec<u8>, value: Option<&str>) {
    match value {
        Some(value) => {
            output.push(1);
            text(output, value);
        }
        None => output.push(0),
    }
}

fn optional_line(output: &mut Vec<u8>, value: Option<u32>) {
    match value {
        Some(value) => {
            output.push(1);
            u32_bytes(output, value);
        }
        None => output.push(0),
    }
}

fn encode_position(output: &mut Vec<u8>, position: &DebugPosition) {
    u32_bytes(output, position.line);
    optional_text(output, position.path.as_deref());
}

fn encode_error(output: &mut Vec<u8>, error: &ErrorSnapshot) {
    text(output, error.kind.as_str());
    text(output, &error.message);
    optional_line(output, error.line);
    optional_line(output, error.column);
    u32_bytes(output, error.frames.len() as u32);
    for frame in &error.frames {
        text(output, &frame.function);
        optional_line(output, frame.line);
        optional_text(output, frame.filename.as_deref());
    }
}

pub fn encode_error_frames(frames: &[ErrorFrame]) -> Vec<u8> {
    let mut output = Vec::new();
    u32_bytes(&mut output, frames.len() as u32);
    for frame in frames {
        text(&mut output, &frame.function);
        optional_line(&mut output, frame.line);
        u64_bytes(
            &mut output,
            frame.source.map_or(u64::MAX, |source| source.get()),
        );
        optional_text(&mut output, frame.filename.as_deref());
    }
    output
}

fn encode_value(output: &mut Vec<u8>, value: &SafeValue) {
    match value {
        SafeValue::None => output.push(0),
        SafeValue::Bool(value) => output.push(if *value { 2 } else { 1 }),
        SafeValue::BigInt { negative, limbs } => {
            output.push(3);
            output.push(u8::from(*negative));
            u32_bytes(output, limbs.len() as u32);
            for limb in limbs {
                u32_bytes(output, *limb);
            }
        }
        SafeValue::Float(bits) => {
            output.push(4);
            u64_bytes(output, *bits);
        }
        SafeValue::String(value) => {
            output.push(5);
            text(output, value);
        }
        SafeValue::List(values) => {
            output.push(6);
            encode_values(output, values);
        }
        SafeValue::Tuple(values) => {
            output.push(7);
            encode_values(output, values);
        }
        SafeValue::Dict(entries) => {
            output.push(8);
            u32_bytes(output, entries.len() as u32);
            for (key, value) in entries {
                self::encode_value(output, key);
                self::encode_value(output, value);
            }
        }
        SafeValue::Record(fields) => {
            output.push(9);
            u32_bytes(output, fields.len() as u32);
            for (name, value) in fields {
                text(output, name);
                self::encode_value(output, value);
            }
        }
        SafeValue::Display(value) => {
            output.push(10);
            text(output, value);
        }
    }
}

fn encode_values(output: &mut Vec<u8>, values: &[SafeValue]) {
    u32_bytes(output, values.len() as u32);
    for value in values {
        encode_value(output, value);
    }
}

pub fn encode_snapshot(snapshot: &Snapshot) -> Vec<u8> {
    let mut output = MAGIC.to_vec();
    text(&mut output, snapshot.state.as_str());
    optional_line(&mut output, snapshot.last_line);
    optional_line(&mut output, snapshot.next_line);
    u32_bytes(&mut output, snapshot.locals.len() as u32);
    for (name, value) in &snapshot.locals {
        text(&mut output, name);
        encode_value(&mut output, value);
    }
    text(&mut output, &snapshot.stdout);
    match &snapshot.error {
        Some(error) => {
            output.push(1);
            encode_error(&mut output, error);
        }
        None => output.push(0),
    }
    match &snapshot.breakpoint {
        Some(position) => {
            output.push(1);
            encode_position(&mut output, position);
        }
        None => output.push(0),
    }
    u64_bytes(&mut output, snapshot.work);
    output
}

pub fn encode_breakpoints(positions: &[DebugPosition]) -> Vec<u8> {
    let mut output = MAGIC.to_vec();
    u32_bytes(&mut output, positions.len() as u32);
    for position in positions {
        encode_position(&mut output, position);
    }
    output
}
