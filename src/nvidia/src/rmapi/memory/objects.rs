//! Ownership of a single heap allocation across RM references. The
//! allocating provider pins the backing until the last reference leaves.
use super::Allocation;
use crate::rmapi::{RmServer, MAX_OBJECTS};
use core::num::NonZeroU16;
use nv_win_abi::NvStatus;

/// Inputs after selecting the new handle and resolving the parent.
pub struct Construction<'a> {
    pub gpu: u32,
    pub client: u32,
    pub parent: u32,
    pub handle: u32,
    pub class: u32,
    pub parameters: &'a mut [u8; 128],
}

/// Return an owner only after successful construction. On failure the
/// constructor owns its rollback and leaves any parameter mutations intact.
pub type Constructor = fn(Construction<'_>) -> Result<Owner, NvStatus>;

/// The token names a retained provider object, independent of a client
/// handle. Resident bytes exclude virtual reservations and shared aliases.
#[must_use]
pub struct Owner {
    token: usize,
    resident: u64,
    release: fn(usize),
}

impl Owner {
    /// The provider may resolve this token only for the borrowed lifetime.
    pub fn token(&self) -> usize {
        self.token
    }

    pub fn new(token: usize, resident: u64, release: fn(usize)) -> Self {
        Self {
            token,
            resident,
            release,
        }
    }

    pub(in crate::rmapi) fn resident(&self) -> u64 {
        self.resident
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        (self.release)(self.token);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reference(NonZeroU16);

impl RmServer {
    /// As with the counter reader, the constructor belongs to this GPU
    /// registration. Outstanding owners keep their own release callback.
    pub fn set_heap_constructor(&mut self, constructor: Option<Constructor>) {
        if self.registration.attached() {
            self.registration.heap_constructor = constructor;
        }
    }

    pub(in crate::rmapi) fn heap_source(&self) -> Option<(u32, Constructor)> {
        let gpu = &self.registration;
        gpu.attached().then_some((gpu.id, gpu.heap_constructor?))
    }

    pub(in crate::rmapi) fn memory_resident(&self, key: Reference) -> u64 {
        self.heap_owners[usize::from(key.0.get()) - 1]
            .as_ref()
            .map_or(0, Owner::resident)
    }

    pub(in crate::rmapi) fn memory_owner(&self, client: u32, handle: u32) -> Option<&Owner> {
        let index = self.object_index(client, handle).ok()?;
        let key = self.objects[index].memory?;
        self.heap_owners[usize::from(key.0.get()) - 1].as_ref()
    }

    fn construct_memory(
        &mut self,
        index: usize,
        create: impl FnOnce(&Self, u32) -> Result<Owner, NvStatus>,
    ) -> Result<(), NvStatus> {
        let slot = self
            .heap_owners
            .iter()
            .position(Option::is_none)
            .ok_or(NvStatus::INSUFFICIENT_RESOURCES)?;
        let owner = create(self, self.objects[index].h_object)?;
        let object = &mut self.objects[index];
        self.vram_used = self
            .vram_used
            .checked_add(owner.resident)
            .ok_or(NvStatus::INSUFFICIENT_RESOURCES)?;
        const {
            assert!(MAX_OBJECTS <= u16::MAX as usize);
        }
        object.memory = NonZeroU16::new((slot + 1) as u16).map(Reference);
        self.heap_owners[slot] = Some(owner);
        Ok(())
    }

    /// 1402C5BC0 selects the handle before 1402798E0 calls the constructor.
    /// Keep that handle visible on later failure, including a depth failure.
    #[inline(never)]
    pub(in crate::rmapi) fn heap_allocation(
        &mut self,
        request: Allocation<'_>,
        source: Option<(u32, Constructor)>,
    ) -> NvStatus {
        let Allocation {
            client,
            device,
            handle,
            class,
            parameters,
        } = request;
        self.owned_allocation(client, device, handle, class, |_, selected| {
            let (gpu, constructor) = source.ok_or(NvStatus::NOT_SUPPORTED)?;
            constructor(Construction {
                gpu,
                client,
                parent: device,
                handle: selected,
                class,
                parameters,
            })
        })
    }

    pub(in crate::rmapi) fn owned_allocation(
        &mut self,
        client: u32,
        device: u32,
        handle: &mut u32,
        class: u32,
        create: impl FnOnce(&Self, u32) -> Result<Owner, NvStatus>,
    ) -> NvStatus {
        if !self.has_client(client) {
            return NvStatus::INVALID_OBJECT_HANDLE;
        }
        if let Err(status) = self.check_class(client, device, *handle, class) {
            return status;
        }
        let index = match self.insert_object(client, device, *handle, class) {
            Ok(index) => index,
            Err(status) => return status,
        };
        *handle = self.objects[index].h_object;
        if let Err(status) = self.construct_memory(index, create) {
            self.release_object(index);
            return status;
        }
        match self.finish_object(index) {
            Ok(_) => NvStatus::OK,
            Err(status) => status,
        }
    }

    pub(crate) fn release_memory(&mut self, index: usize) {
        let Some(key) = self.objects[index].memory.take() else {
            return;
        };
        if self.objects.iter().any(|o| o.memory == Some(key)) {
            return;
        }
        if let Some(owner) = self.heap_owners[usize::from(key.0.get()) - 1].take() {
            self.vram_used -= owner.resident;
        }
    }

    /// The device owner must quiesce DMA before unregistering the GPU.
    pub(crate) fn drain_heap(&mut self) {
        for i in 0..MAX_OBJECTS {
            let o = &self.objects[i];
            if o.memory.is_some() {
                self.free_object(o.h_client, o.h_object);
            }
        }
    }
}
