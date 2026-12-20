use crate::compiler::names::name_flag;
use crate::compiler::{LexDiagnosticKind, LexOutput, TokenKind};
use crate::error::Error;

const MAGIC: &[u8; 4] = b"SCA1";
const RECORD_BYTES: usize = 16;

fn write_u32(output: &mut Vec<u8>, value: usize) -> Result<(), Error> {
    let value = u32::try_from(value).map_err(|_| Error::internal("analysis value is too large"))?;
    output.extend_from_slice(&value.to_le_bytes());
    Ok(())
}

fn reserve_records(output: &mut Vec<u8>, count: usize) -> Result<(), Error> {
    let bytes = count
        .checked_mul(RECORD_BYTES)
        .ok_or_else(|| Error::internal("analysis output size overflow"))?;
    output
        .try_reserve(bytes)
        .map_err(|_| Error::internal("analysis output allocation failed"))
}

pub(crate) fn encode_analysis(analysis: &LexOutput, source: &str) -> Result<Vec<u8>, Error> {
    let mut output = Vec::new();
    reserve_records(
        &mut output,
        analysis.tokens.len() + analysis.diagnostics.len(),
    )?;
    output.extend_from_slice(MAGIC);
    write_u32(&mut output, analysis.tokens.len())?;
    write_u32(&mut output, analysis.diagnostics.len())?;
    write_u32(&mut output, analysis.delimiter_depth)?;
    for token in &analysis.tokens {
        output.push(token.kind.code());
        let name_flags = if token.kind == TokenKind::Name {
            let name = source
                .get(token.start..token.end)
                .ok_or_else(|| Error::internal("analysis token span is invalid"))?;
            name_flag(name)
        } else {
            0
        };
        output.push(u8::from(token.kind.is_synthetic()) | name_flags);
        output.extend_from_slice(&0_u16.to_le_bytes());
        write_u32(&mut output, token.start)?;
        write_u32(&mut output, token.end)?;
        write_u32(&mut output, token.line as usize)?;
    }
    for diagnostic in &analysis.diagnostics {
        output.push(match diagnostic.kind {
            LexDiagnosticKind::TokenError => 1,
            LexDiagnosticKind::IndentError => 2,
            LexDiagnosticKind::ErrorToken => 3,
        });
        output.push(0);
        output.extend_from_slice(&0_u16.to_le_bytes());
        write_u32(&mut output, diagnostic.start)?;
        write_u32(&mut output, diagnostic.end)?;
        write_u32(&mut output, diagnostic.line as usize)?;
    }
    Ok(output)
}
