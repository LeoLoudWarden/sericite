use crate::accounting::{AccountRoute, AllocationReceipt, PrimitiveContext};
use crate::error::{Error, ResourceKind, with_cleanup};
use crate::heap::Handle;

pub const CREATED_BATCH_OVERHEAD_BYTES: u64 = 64;

fn empty_receipt() -> AllocationReceipt {
    AllocationReceipt {
        route: AccountRoute {
            accounts: Vec::new(),
        },
        bytes: 0,
        objects: 0,
    }
}

#[derive(Debug)]
pub struct MeteredVec<T> {
    values: Vec<T>,
    receipt: Option<AllocationReceipt>,
}

impl<T> Default for MeteredVec<T> {
    fn default() -> Self {
        Self {
            values: Vec::new(),
            receipt: None,
        }
    }
}

impl<T> MeteredVec<T> {
    pub fn with_capacity(capacity: usize, meter: &mut dyn PrimitiveContext) -> Result<Self, Error> {
        let requested = capacity as u64 * size_of::<T>() as u64;
        let mut receipt = meter.allocate_scratch(requested)?;
        let mut values = Vec::new();
        if values.try_reserve_exact(capacity).is_err() {
            meter.release_scratch(receipt);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                meter.current_account(),
                "metered vector allocation failed",
            ));
        }
        let actual = values.capacity() as u64 * size_of::<T>() as u64;
        if actual > requested
            && let Err(error) = meter.grow_scratch(&mut receipt, actual - requested)
        {
            meter.release_scratch(receipt);
            return Err(error);
        }
        Ok(Self {
            values,
            receipt: Some(receipt),
        })
    }

    pub fn try_reserve(
        &mut self,
        additional: usize,
        meter: &mut dyn PrimitiveContext,
    ) -> Result<(), Error> {
        if self.values.capacity() - self.values.len() >= additional {
            return Ok(());
        }
        if self.receipt.is_none() {
            self.receipt = Some(meter.allocate_scratch(0)?);
        }
        let requested = additional as u64 * size_of::<T>() as u64;
        let receipt = self
            .receipt
            .as_mut()
            .ok_or_else(|| Error::internal("metered vector receipt is missing"))?;
        meter.grow_scratch(receipt, requested)?;
        let old_capacity = self.values.capacity();
        if self.values.try_reserve_exact(additional).is_err() {
            let error = Error::resource(
                ResourceKind::LiveHeapBytes,
                meter.current_account(),
                "metered vector allocation failed",
            );
            return with_cleanup(Err(error), meter.release_scratch_bytes(receipt, requested));
        }
        let actual = (self.values.capacity() - old_capacity) as u64 * size_of::<T>() as u64;
        if actual > requested
            && let Err(error) = meter.grow_scratch(receipt, actual - requested)
        {
            self.values.shrink_to(old_capacity);
            return with_cleanup(Err(error), meter.release_scratch_bytes(receipt, requested));
        }
        Ok(())
    }

    pub fn push(&mut self, value: T, meter: &mut dyn PrimitiveContext) -> Result<(), Error> {
        self.try_reserve(1, meter)?;
        self.values.push(value);
        Ok(())
    }

    pub fn pop(&mut self) -> Option<T> {
        self.values.pop()
    }

    pub fn remove(&mut self, index: usize) -> T {
        self.values.remove(index)
    }

    pub(crate) fn push_reserved(&mut self, value: T) {
        assert!(self.values.len() < self.values.capacity());
        self.values.push(value);
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub(crate) fn get(&self, index: usize) -> Option<&T> {
        self.values.get(index)
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.values.capacity()
    }

    pub fn as_slice(&self) -> &[T] {
        &self.values
    }

    pub fn as_mut_slice(&mut self) -> &mut [T] {
        &mut self.values
    }

    pub fn has_receipt(&self) -> bool {
        self.receipt.is_some()
    }

    pub fn take_receipt(&mut self) -> Option<AllocationReceipt> {
        self.receipt.take()
    }

    pub fn into_parts(self) -> (Vec<T>, Option<AllocationReceipt>) {
        (self.values, self.receipt)
    }

    pub fn release(&mut self, meter: &mut dyn PrimitiveContext) {
        if let Some(receipt) = self.receipt.take() {
            meter.release_scratch(receipt);
        }
    }
}

impl<T> std::ops::Deref for MeteredVec<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl<T> std::ops::DerefMut for MeteredVec<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.as_mut_slice()
    }
}

#[derive(Debug)]
pub struct CreatedObjects {
    pub handles: Vec<Handle>,
    pub receipt: Option<AllocationReceipt>,
}

impl CreatedObjects {
    pub fn single(handle: Handle) -> Self {
        Self {
            handles: vec![handle],
            receipt: None,
        }
    }
}

#[derive(Debug)]
pub struct CreatedBatch {
    handles: Vec<Handle>,
    receipt: AllocationReceipt,
    pub(crate) next: Option<Box<CreatedBatch>>,
}

impl Drop for CreatedBatch {
    fn drop(&mut self) {
        let mut next = self.next.take();
        while let Some(mut batch) = next {
            next = batch.next.take();
        }
    }
}

impl CreatedBatch {
    pub fn with_capacity(
        capacity: usize,
        meter: &mut dyn PrimitiveContext,
    ) -> Result<Box<Self>, Error> {
        let values = MeteredVec::with_capacity(capacity, meter)?;
        let (handles, receipt) = values.into_parts();
        Self::from_objects(CreatedObjects { handles, receipt }, meter)
    }

    pub fn from_objects(
        objects: CreatedObjects,
        meter: &mut dyn PrimitiveContext,
    ) -> Result<Box<Self>, Error> {
        let CreatedObjects { handles, receipt } = objects;
        let required =
            handles.capacity() as u64 * size_of::<Handle>() as u64 + CREATED_BATCH_OVERHEAD_BYTES;
        let mut receipt = match receipt {
            Some(receipt) => receipt,
            None => meter.allocate_scratch(0)?,
        };
        let additional = required.saturating_sub(receipt.bytes);
        if additional != 0
            && let Err(error) = meter.grow_scratch(&mut receipt, additional)
        {
            return Err(release_created(handles, receipt, meter, error));
        }
        Ok(Box::new(Self {
            handles,
            receipt,
            next: None,
        }))
    }

    pub fn single(handle: Handle, meter: &mut dyn PrimitiveContext) -> Result<Box<Self>, Error> {
        Self::from_objects(CreatedObjects::single(handle), meter)
    }

    pub fn try_reserve(
        &mut self,
        additional: usize,
        meter: &mut dyn PrimitiveContext,
    ) -> Result<(), Error> {
        if self.handles.capacity() - self.handles.len() >= additional {
            return Ok(());
        }
        let old_capacity = self.handles.capacity();
        let requested = additional as u64 * size_of::<Handle>() as u64;
        meter.grow_scratch(&mut self.receipt, requested)?;
        if self.handles.try_reserve_exact(additional).is_err() {
            let error = Error::resource(
                ResourceKind::LiveHeapBytes,
                meter.current_account(),
                "owned handle allocation failed",
            );
            return with_cleanup(
                Err(error),
                meter.release_scratch_bytes(&mut self.receipt, requested),
            );
        }
        let actual = (self.handles.capacity() - old_capacity) as u64 * size_of::<Handle>() as u64;
        if actual > requested
            && let Err(error) = meter.grow_scratch(&mut self.receipt, actual - requested)
        {
            self.handles.shrink_to(old_capacity);
            return with_cleanup(
                Err(error),
                meter.release_scratch_bytes(&mut self.receipt, requested),
            );
        }
        Ok(())
    }

    pub fn push(&mut self, handle: Handle, meter: &mut dyn PrimitiveContext) -> Result<(), Error> {
        self.try_reserve(1, meter)?;
        self.handles.push(handle);
        Ok(())
    }

    pub fn pop(&mut self) -> Option<Handle> {
        self.handles.pop()
    }

    pub fn disown(&mut self, handle: Handle) -> bool {
        let mut current = self;
        loop {
            if let Some(index) = current
                .handles
                .iter()
                .position(|candidate| *candidate == handle)
            {
                current.handles.remove(index);
                return true;
            }
            let Some(next) = current.next.as_deref_mut() else {
                return false;
            };
            current = next;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.handles.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.handles.len()
    }

    #[cfg(test)]
    pub(crate) fn capacity(&self) -> usize {
        self.handles.capacity()
    }

    #[cfg(test)]
    pub(crate) fn receipt_bytes(&self) -> u64 {
        self.receipt.bytes
    }

    pub fn into_parts(mut self) -> (Vec<Handle>, AllocationReceipt, Option<Box<CreatedBatch>>) {
        let handles = std::mem::take(&mut self.handles);
        let next = self.next.take();
        let receipt = std::mem::replace(&mut self.receipt, empty_receipt());
        (handles, receipt, next)
    }
}

fn release_created(
    handles: Vec<Handle>,
    receipt: AllocationReceipt,
    meter: &mut dyn PrimitiveContext,
    error: Error,
) -> Error {
    for handle in handles {
        let _ = meter.release(handle);
    }
    meter.release_scratch(receipt);
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn created_batch_automatic_drop_does_not_recurse() {
        let mut chain = None;
        for _ in 0..100_000 {
            chain = Some(Box::new(CreatedBatch {
                handles: Vec::new(),
                receipt: empty_receipt(),
                next: chain,
            }));
        }
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || drop(chain))
            .unwrap()
            .join()
            .unwrap();
    }
}
