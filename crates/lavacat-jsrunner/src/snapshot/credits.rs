//! Both endpoints track the same three slots independently. No credit
//! can be reused before the last local reader's release reaches a request.
use crate::{FRAME_SLOTS, RunnerError, error};

#[derive(Clone, Copy, Default)]
pub(crate) struct Credits {
    slots: [Option<u64>; FRAME_SLOTS],
    cursor: usize,
    last: u64,
}

impl Credits {
    pub(crate) fn used(&self) -> usize {
        self.slots.iter().flatten().count()
    }

    pub(crate) fn last_sequence(&self) -> u64 {
        self.last
    }

    pub(crate) fn next(&self) -> Result<u8, RunnerError> {
        (0..FRAME_SLOTS)
            .map(|i| (self.cursor + i) % FRAME_SLOTS)
            .find(|&i| self.slots[i].is_none())
            .map(|i| i as u8)
            .ok_or_else(|| error("all layout slots are in use"))
    }

    pub(crate) fn accept(&mut self, slot: u8, sequence: u64) -> Result<(), RunnerError> {
        // A failed layout may skip a sequence, but a live process never rewinds.
        if self.next()? != slot || sequence <= self.last {
            return Err(error("unexpected frame slot or sequence"));
        }
        self.slots[slot as usize] = Some(sequence);
        self.cursor = (slot as usize + 1) % FRAME_SLOTS;
        self.last = sequence;
        Ok(())
    }

    pub(crate) fn release(&mut self, released: &[(u8, u64)]) -> Result<(), RunnerError> {
        if released.len() > FRAME_SLOTS {
            return Err(error("too many frame releases"));
        }
        let mut slots = self.slots;
        for &(index, sequence) in released {
            let slot = slots
                .get_mut(index as usize)
                .ok_or_else(|| error("invalid frame slot"))?;
            if *slot != Some(sequence) {
                return Err(error("stale frame credit"));
            }
            *slot = None;
        }
        self.slots = slots;
        Ok(())
    }
}
