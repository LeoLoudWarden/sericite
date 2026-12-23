use crate::accounting::Meter;
use crate::error::Error;
use crate::heap::decode_codepoint;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FormatSpec {
    pub fill: u32,
    pub fill_explicit: bool,
    pub align: Option<u8>,
    pub sign: Option<u8>,
    pub negative_zero: bool,
    pub alternate: bool,
    pub zero: bool,
    pub width: u64,
    pub grouping: Option<u8>,
    pub precision: Option<u64>,
    pub presentation: u8,
}

impl FormatSpec {
    pub fn rendered_sign(&self, negative: bool) -> Option<u8> {
        if negative {
            Some(b'-')
        } else {
            self.sign.filter(|sign| *sign != b'-')
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Align,
    Sign,
    NegativeZero,
    Alternate,
    Zero,
    Width,
    Grouping,
    Precision,
    PrecisionDigits,
    Presentation,
    Done,
}

#[derive(Debug)]
pub struct SpecParser {
    spec: FormatSpec,
    position: usize,
    stage: Stage,
    saw_precision_digit: bool,
}

impl Default for SpecParser {
    fn default() -> Self {
        Self {
            spec: FormatSpec {
                fill: b' ' as u32,
                ..FormatSpec::default()
            },
            position: 0,
            stage: Stage::Align,
            saw_precision_digit: false,
        }
    }
}

impl SpecParser {
    fn invalid() -> Error {
        Error::conversion("invalid format spec")
    }

    fn ascii(codepoint: u32) -> Option<u8> {
        u8::try_from(codepoint).ok()
    }

    fn codepoint(bytes: &[u8], position: usize) -> Result<Option<(u32, usize)>, Error> {
        if position == bytes.len() {
            return Ok(None);
        }
        decode_codepoint(bytes, position)
            .map(Some)
            .ok_or_else(|| Error::internal("format spec contains invalid UTF-8"))
    }

    fn number(
        &mut self,
        codepoint: u32,
        precision: bool,
        meter: &Meter<'_>,
    ) -> Result<bool, Error> {
        if !(b'0' as u32..=b'9' as u32).contains(&codepoint) {
            return Ok(false);
        }
        let digit = u64::from(codepoint as u8 - b'0');
        let current = if precision {
            self.spec.precision.unwrap_or(0)
        } else {
            self.spec.width
        };
        let value = current
            .checked_mul(10)
            .and_then(|value| value.checked_add(digit))
            .ok_or_else(|| {
                Error::resource(
                    crate::error::ResourceKind::TextCodepoints,
                    meter.current_account(),
                    "formatted string size limit exceeded",
                )
            })?;
        meter.check_text_codepoints(value)?;
        if precision {
            self.spec.precision = Some(value);
            self.saw_precision_digit = true;
        } else {
            self.spec.width = value;
        }
        Ok(true)
    }

    pub fn step(&mut self, bytes: &[u8], meter: &mut Meter<'_>) -> Result<bool, Error> {
        let Some((codepoint, width)) = Self::codepoint(bytes, self.position)? else {
            match self.stage {
                Stage::PrecisionDigits if !self.saw_precision_digit => {
                    return Err(Self::invalid());
                }
                Stage::Done => return Ok(true),
                _ => self.stage = Stage::Done,
            }
            return Ok(false);
        };
        meter.work(width as u64)?;
        match self.stage {
            Stage::Align => {
                if let Some((next, next_width)) = Self::codepoint(bytes, self.position + width)?
                    && matches!(Self::ascii(next), Some(b'<' | b'>' | b'=' | b'^'))
                {
                    self.spec.fill = codepoint;
                    self.spec.fill_explicit = true;
                    self.spec.align = Some(next as u8);
                    self.position += width + next_width;
                    meter.work(next_width as u64)?;
                    self.stage = Stage::Sign;
                    return Ok(false);
                }
                if matches!(Self::ascii(codepoint), Some(b'<' | b'>' | b'=' | b'^')) {
                    self.spec.align = Some(codepoint as u8);
                    self.position += width;
                }
                self.stage = Stage::Sign;
            }
            Stage::Sign => {
                if matches!(Self::ascii(codepoint), Some(b'+' | b'-' | b' ')) {
                    self.spec.sign = Some(codepoint as u8);
                    self.position += width;
                }
                self.stage = Stage::NegativeZero;
            }
            Stage::NegativeZero => {
                if codepoint == b'z' as u32 {
                    self.spec.negative_zero = true;
                    self.position += width;
                }
                self.stage = Stage::Alternate;
            }
            Stage::Alternate => {
                if codepoint == b'#' as u32 {
                    self.spec.alternate = true;
                    self.position += width;
                }
                self.stage = Stage::Zero;
            }
            Stage::Zero => {
                if codepoint == b'0' as u32 {
                    self.spec.zero = true;
                    self.position += width;
                }
                self.stage = Stage::Width;
            }
            Stage::Width => {
                if self.number(codepoint, false, meter)? {
                    self.position += width;
                } else {
                    self.stage = Stage::Grouping;
                }
            }
            Stage::Grouping => {
                if matches!(Self::ascii(codepoint), Some(b',' | b'_')) {
                    self.spec.grouping = Some(codepoint as u8);
                    self.position += width;
                }
                self.stage = Stage::Precision;
            }
            Stage::Precision => {
                if codepoint == b'.' as u32 {
                    self.position += width;
                    self.stage = Stage::PrecisionDigits;
                } else {
                    self.stage = Stage::Presentation;
                }
            }
            Stage::PrecisionDigits => {
                if self.number(codepoint, true, meter)? {
                    self.position += width;
                } else if self.saw_precision_digit {
                    self.stage = Stage::Presentation;
                } else {
                    return Err(Self::invalid());
                }
            }
            Stage::Presentation => {
                if codepoint > 0x7f {
                    return Err(Self::invalid());
                }
                self.spec.presentation = codepoint as u8;
                self.position += width;
                self.stage = Stage::Done;
            }
            Stage::Done => return Err(Self::invalid()),
        }
        Ok(false)
    }

    pub fn spec(&self) -> FormatSpec {
        self.spec
    }
}
