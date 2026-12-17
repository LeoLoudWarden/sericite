use crate::heap::Handle;
use crate::value::{ReturnPayload, Value};

pub trait Trace {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle));
}

impl Trace for Handle {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        visitor(*self);
    }
}

impl Trace for Value {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        if let Some(handle) = self.as_handle() {
            visitor(handle);
        }
    }
}

impl Trace for ReturnPayload {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        if let ReturnPayload::Value(value) = self {
            value.trace_handles(visitor);
        }
    }
}

impl<T: Trace> Trace for Option<T> {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        if let Some(value) = self {
            value.trace_handles(visitor);
        }
    }
}

impl<T: Trace> Trace for Box<T> {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.as_ref().trace_handles(visitor);
    }
}

impl<T: Trace> Trace for &T {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        (*self).trace_handles(visitor);
    }
}
