use crate::accounting::AllocationReceipt;
use crate::error::Error;

pub const BIGINT_OVERHEAD_BYTES: u64 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Handle {
    pub(crate) index: usize,
    pub(crate) generation: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BigInt {
    pub(crate) negative: bool,
    pub(crate) limbs: Vec<u32>,
}

impl BigInt {
    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    pub fn is_negative(&self) -> bool {
        self.negative
    }

    pub fn bit_length(&self) -> u32 {
        let Some((&high, lower)) = self.limbs.split_last() else {
            return 0;
        };
        (lower.len() as u32) * 32 + (u32::BITS - high.leading_zeros())
    }

    pub fn to_hex(&self) -> String {
        let Some((&high, lower)) = self.limbs.split_last() else {
            return "0".to_owned();
        };
        let mut result = if self.negative {
            "-".to_owned()
        } else {
            String::new()
        };
        result.push_str(&format!("{high:x}"));
        for limb in lower.iter().rev() {
            result.push_str(&format!("{limb:08x}"));
        }
        result
    }

    pub(crate) fn normalize(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
        if self.limbs.is_empty() {
            self.negative = false;
        }
    }
}

#[derive(Debug)]
pub enum Object {
    BigInt(BigInt),
}

#[derive(Debug)]
pub(crate) struct HeapObject {
    pub object: Object,
    pub receipt: AllocationReceipt,
}

#[derive(Debug)]
struct Slot {
    generation: u32,
    object: Option<HeapObject>,
}

#[derive(Debug, Default)]
pub struct Heap {
    slots: Vec<Slot>,
    free: Vec<usize>,
}

impl Heap {
    pub(crate) fn reserve_slot(&mut self) -> Result<usize, Error> {
        if let Some(index) = self.free.pop() {
            return Ok(index);
        }
        self.slots
            .try_reserve(1)
            .map_err(|_| Error::internal("heap slot table allocation failed"))?;
        self.free
            .try_reserve(1)
            .map_err(|_| Error::internal("heap free list allocation failed"))?;
        let index = self.slots.len();
        self.slots.push(Slot {
            generation: 0,
            object: None,
        });
        Ok(index)
    }

    pub(crate) fn insert(
        &mut self,
        index: usize,
        object: Object,
        receipt: AllocationReceipt,
    ) -> Handle {
        let slot = &mut self.slots[index];
        slot.object = Some(HeapObject { object, receipt });
        Handle {
            index,
            generation: slot.generation,
        }
    }

    pub fn object(&self, handle: Handle) -> Result<&Object, Error> {
        self.slot(handle)?
            .object
            .as_ref()
            .map(|object| &object.object)
            .ok_or_else(|| Error::internal("heap handle is not live"))
    }

    pub fn bigint(&self, handle: Handle) -> Result<&BigInt, Error> {
        match self.object(handle)? {
            Object::BigInt(bigint) => Ok(bigint),
        }
    }

    pub fn bigint_mut(&mut self, handle: Handle) -> Result<&mut BigInt, Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .as_mut()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        match &mut object.object {
            Object::BigInt(bigint) => Ok(bigint),
        }
    }

    pub(crate) fn remove(&mut self, handle: Handle) -> Result<HeapObject, Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .take()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        slot.generation = slot.generation.wrapping_add(1);
        self.free.push(handle.index);
        Ok(object)
    }

    fn slot(&self, handle: Handle) -> Result<&Slot, Error> {
        let slot = self
            .slots
            .get(handle.index)
            .ok_or_else(|| Error::internal("heap handle is out of bounds"))?;
        if slot.generation != handle.generation {
            return Err(Error::internal("heap handle generation is stale"));
        }
        Ok(slot)
    }

    fn slot_mut(&mut self, handle: Handle) -> Result<&mut Slot, Error> {
        let slot = self
            .slots
            .get_mut(handle.index)
            .ok_or_else(|| Error::internal("heap handle is out of bounds"))?;
        if slot.generation != handle.generation {
            return Err(Error::internal("heap handle generation is stale"));
        }
        Ok(slot)
    }
}
