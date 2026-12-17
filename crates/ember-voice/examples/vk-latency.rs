//! Frame-time probe: every 1/75 s submit a tiny GPU job (fill a 1 MiB buffer, plus a few
//! hundred dispatch-free commands) to a graphics-capable queue and measure submit->fence time.
//! Run it alongside a whisper transcription to see how much a co-running job delays small
//! submissions. Prints a histogram when it ends. Usage: vk-latency [seconds=30] [hz=75] [fill_MiB=1] (a larger fill emulates a heavier frame)
use ash::vk;
use std::time::{Duration, Instant};

fn main() {
    let secs: f32 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(30.0);
    let hz: f32 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(75.0);
    let mib: u64 = std::env::args().nth(3).and_then(|s| s.parse().ok()).unwrap_or(1);
    unsafe {
        let entry = ash::Entry::load().unwrap();
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
        let inst = entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None).unwrap();
        let pd = inst.enumerate_physical_devices().unwrap()[0];
        let qf = inst
            .get_physical_device_queue_family_properties(pd)
            .iter()
            .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS))
            .unwrap() as u32;
        let prio = [1.0f32];
        let qi = [vk::DeviceQueueCreateInfo::default().queue_family_index(qf).queue_priorities(&prio)];
        let dev = inst.create_device(pd, &vk::DeviceCreateInfo::default().queue_create_infos(&qi), None).unwrap();
        let q = dev.get_device_queue(qf, 0);
        let pool = dev.create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(qf).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER), None).unwrap();
        let cb = dev.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(1)).unwrap()[0];
        let buf = dev.create_buffer(&vk::BufferCreateInfo::default().size(mib << 20).usage(vk::BufferUsageFlags::TRANSFER_DST), None).unwrap();
        let req = dev.get_buffer_memory_requirements(buf);
        let mp = inst.get_physical_device_memory_properties(pd);
        let mt = (0..mp.memory_type_count).find(|&i| req.memory_type_bits & (1 << i) != 0 && mp.memory_types[i as usize].property_flags.contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)).unwrap();
        let mem = dev.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mt), None).unwrap();
        dev.bind_buffer_memory(buf, mem, 0).unwrap();
        let fence = dev.create_fence(&vk::FenceCreateInfo::default(), None).unwrap();

        let period = Duration::from_secs_f32(1.0 / hz);
        let start = Instant::now();
        let mut next = start;
        let mut lat: Vec<f32> = Vec::new();
        while start.elapsed().as_secs_f32() < secs {
            dev.begin_command_buffer(cb, &vk::CommandBufferBeginInfo::default()).unwrap();
            dev.cmd_fill_buffer(cb, buf, 0, vk::WHOLE_SIZE, 0x1234);
            dev.end_command_buffer(cb).unwrap();
            let t = Instant::now();
            let cbs = [cb];
            dev.queue_submit(q, &[vk::SubmitInfo::default().command_buffers(&cbs)], fence).unwrap();
            dev.wait_for_fences(&[fence], true, u64::MAX).unwrap();
            lat.push(t.elapsed().as_secs_f32() * 1000.0);
            dev.reset_fences(&[fence]).unwrap();
            next += period;
            let now = Instant::now();
            if next > now { std::thread::sleep(next - now) } else { next = now }
        }
        lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let n = lat.len();
        let p = |f: f32| lat[((n as f32 * f) as usize).min(n - 1)];
        let over = lat.iter().filter(|&&l| l > 2.0).count();
        println!("n={n} p50={:.3} p90={:.3} p99={:.3} max={:.3} ms; >2ms: {over}; >13.3ms(frame): {}", p(0.5), p(0.9), p(0.99), lat[n - 1], lat.iter().filter(|&&l| l > 13.3).count());
    }
}
