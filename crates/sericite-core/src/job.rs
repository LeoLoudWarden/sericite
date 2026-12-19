use crate::accounting::Meter;
use crate::error::CoreResult;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress<T> {
    Continue,
    Done(T),
}

pub trait Job {
    type Output;

    fn step(&mut self, meter: &mut Meter<'_>) -> CoreResult<Progress<Self::Output>>;
}
