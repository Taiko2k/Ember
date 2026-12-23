//! The memory that a film's frames are read into, for the graphics card to copy from
//! ([`crate::film::Store`]). It is made and freed on the film's own thread.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ash::vk;

use super::device::VkContext;
use crate::film::{PLACES, Store, Stores};

/// All of it, so that none is left when the device goes.
pub struct Films {
    device: ash::Device,
    memory: vk::PhysicalDeviceMemoryProperties,
    /// How many there are. None: the device is gone.
    live: Arc<Mutex<Option<usize>>>,
}

struct Staging {
    device: ash::Device,
    buffer: vk::Buffer,
    mem: vk::DeviceMemory,
    ptr: *mut u8,
    each: usize,
    live: Arc<Mutex<Option<usize>>>,
}

// Mapped for as long as it exists. Who may write where is up to the film.
unsafe impl Send for Staging {}
unsafe impl Sync for Staging {}

impl Store for Staging {
    fn place(&self, i: usize) -> *mut u8 {
        assert!(i < PLACES);
        unsafe { self.ptr.add(i * self.each) }
    }

    fn buffer(&self) -> (vk::Buffer, u64) {
        (self.buffer, self.each as u64)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(n) = live.as_mut() {
            unsafe {
                self.device.destroy_buffer(self.buffer, None);
                self.device.free_memory(self.mem, None);
            }
            *n -= 1;
        }
    }
}

impl Films {
    pub fn new(vkc: &VkContext) -> Self {
        Self { device: vkc.device.clone(), memory: vkc.memory_props, live: Arc::new(Mutex::new(Some(0))) }
    }

    pub fn stores(&self) -> Stores {
        let (device, memory, live) = (self.device.clone(), self.memory, self.live.clone());
        Arc::new(move |each| {
            // Held meanwhile: the device can't go away.
            let mut n = live.lock().unwrap_or_else(PoisonError::into_inner);
            let count = n.as_mut()?;
            let (buffer, mem, ptr) = unsafe { allocate(&device, &memory, (each * PLACES) as u64) }.inspect_err(|e| log::warn!("[film] no memory: {e}")).ok()?;
            *count += 1;
            Some(Arc::new(Staging { device: device.clone(), buffer, mem, ptr, each, live: live.clone() }) as Arc<dyn Store>)
        })
    }

    /// Before the device is destroyed, with all films dropped: waits for their threads.
    pub fn close(&self) {
        let start = Instant::now();
        loop {
            let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
            if live.is_none_or(|n| n == 0) || start.elapsed() > Duration::from_secs(1) {
                *live = None;
                return;
            }
            drop(live);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// Mapped memory, preferably ordinary: it is written by the processor and read once.
unsafe fn allocate(d: &ash::Device, props: &vk::PhysicalDeviceMemoryProperties, size: u64) -> Result<(vk::Buffer, vk::DeviceMemory, *mut u8), vk::Result> {
    use vk::MemoryPropertyFlags as F;
    unsafe {
        let buffer = d.create_buffer(&vk::BufferCreateInfo::default().size(size).usage(vk::BufferUsageFlags::TRANSFER_SRC), None)?;
        let req = d.get_buffer_memory_requirements(buffer);
        let fits = |i: &u32| req.memory_type_bits & (1 << i) != 0 && props.memory_types[*i as usize].property_flags.contains(F::HOST_VISIBLE | F::HOST_COHERENT);
        let kind = (0..props.memory_type_count).filter(fits).min_by_key(|i| props.memory_types[*i as usize].property_flags.contains(F::DEVICE_LOCAL));
        let mapped = (|| {
            let info = vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(kind.ok_or(vk::Result::ERROR_OUT_OF_HOST_MEMORY)?);
            let mem = d.allocate_memory(&info, None)?;
            let ptr = d.bind_buffer_memory(buffer, mem, 0).and_then(|()| d.map_memory(mem, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()));
            ptr.map(|p| (mem, p.cast())).inspect_err(|_| d.free_memory(mem, None))
        })();
        mapped.map(|(mem, ptr)| (buffer, mem, ptr)).inspect_err(|_| d.destroy_buffer(buffer, None))
    }
}
