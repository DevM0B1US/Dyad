//! Minimal wlr-screencopy capture of a named Wayland output (the MangoWM virtual monitor).

use anyhow::{anyhow, Result};
use std::fs::File;
use std::os::fd::{AsFd, FromRawFd};
use std::ptr;
use std::time::{Duration, Instant};

use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_frame_v1::{
    self, ZwlrScreencopyFrameV1,
};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;

#[derive(Default)]
struct OutputInfo {
    output: Option<WlOutput>,
    name: Option<String>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

struct FrameState {
    frame: ZwlrScreencopyFrameV1,
    format: u32,
    width: u32,
    height: u32,
    stride: u32,
    buffer: Option<WlBuffer>,
    pool: Option<WlShmPool>,
    file: Option<File>,
    mapping: Option<(*mut u8, usize)>,
    ready: bool,
    failed: bool,
    data: Vec<u8>,
}

impl FrameState {
    fn cleanup(&mut self) {
        if let Some(buffer) = self.buffer.take() {
            buffer.destroy();
        }
        if let Some(pool) = self.pool.take() {
            pool.destroy();
        }
        if let Some((ptr, len)) = self.mapping.take() {
            unsafe {
                libc::munmap(ptr as *mut libc::c_void, len);
            }
        }
        self.file.take();
    }
}

impl Drop for FrameState {
    fn drop(&mut self) {
        self.cleanup();
    }
}

struct WlState {
    shm: WlShm,
    outputs: Vec<OutputInfo>,
    screencopy: ZwlrScreencopyManagerV1,
    current: Option<FrameState>,
    deadline_ready: bool,
}

impl WlState {
    fn current_mut(&mut self) -> &mut FrameState {
        self.current.as_mut().expect("frame state")
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for WlState {
    fn event(
        _state: &mut Self,
        _proxy: &WlRegistry,
        _event: <WlRegistry as Proxy>::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlOutput, ()> for WlState {
    fn event(
        _state: &mut Self,
        _proxy: &WlOutput,
        _event: <WlOutput as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZxdgOutputManagerV1, ()> for WlState {
    fn event(
        _state: &mut Self,
        _proxy: &ZxdgOutputManagerV1,
        _event: <ZxdgOutputManagerV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZxdgOutputV1, usize> for WlState {
    fn event(
        state: &mut Self,
        _proxy: &ZxdgOutputV1,
        event: <ZxdgOutputV1 as Proxy>::Event,
        data: &usize,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let Some(out) = state.outputs.get_mut(*data) {
            match event {
                zxdg_output_v1::Event::Name { name } => out.name = Some(name),
                zxdg_output_v1::Event::LogicalPosition { x, y } => {
                    out.x = x;
                    out.y = y;
                }
                zxdg_output_v1::Event::LogicalSize { width, height } => {
                    out.w = width;
                    out.h = height;
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, ()> for WlState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwlrScreencopyManagerV1,
        _event: <ZwlrScreencopyManagerV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(WlState: ignore WlShm);
delegate_noop!(WlState: ignore WlShmPool);
delegate_noop!(WlState: ignore WlBuffer);

impl Dispatch<ZwlrScreencopyFrameV1, ()> for WlState {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrScreencopyFrameV1,
        event: <ZwlrScreencopyFrameV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer { format, width, height, stride } => {
                let f = state.current_mut();
                f.format = format;
                f.width = width;
                f.height = height;
                f.stride = stride;
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => {
                let size = match {
                    let f = state.current.as_ref().unwrap();
                    (f.stride as usize).checked_mul(f.height as usize)
                } {
                    Some(s) if s > 0 => s,
                    _ => {
                        state.current_mut().failed = true;
                        return;
                    }
                };
                let name = b"dyad-shm\0";
                let fd = unsafe {
                    libc::memfd_create(name.as_ptr() as *const libc::c_char, libc::MFD_CLOEXEC)
                };
                if fd < 0 {
                    state.current_mut().failed = true;
                    return;
                }
                let file = unsafe { File::from_raw_fd(fd) };
                if file.set_len(size as u64).is_err() {
                    state.current_mut().failed = true;
                    return;
                }
                let ptr = unsafe {
                    libc::mmap(
                        ptr::null_mut(),
                        size,
                        libc::PROT_READ | libc::PROT_WRITE,
                        libc::MAP_SHARED,
                        fd,
                        0,
                    )
                };
                if ptr == libc::MAP_FAILED {
                    state.current_mut().failed = true;
                    return;
                }
                let (w, h, stride, fmt) = {
                    let f = state.current.as_ref().unwrap();
                    (f.width as i32, f.height as i32, f.stride as i32, f.format)
                };
                let pool = state.shm.create_pool(file.as_fd(), size as i32, qh, ());
                let format = Format::try_from(fmt).unwrap_or(Format::Xrgb8888);
                let buffer = pool.create_buffer(0, w, h, stride, format, qh, ());
                let frame = {
                    let f = state.current.as_ref().unwrap();
                    f.frame.clone()
                };
                frame.copy(&buffer);
                let f = state.current_mut();
                f.buffer = Some(buffer);
                f.pool = Some(pool);
                f.file = Some(file);
                f.mapping = Some((ptr as *mut u8, size));
            }
            zwlr_screencopy_frame_v1::Event::Ready { .. } => {
                let f = state.current_mut();
                if let Some((ptr, len)) = f.mapping.take() {
                    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
                    f.data = slice.to_vec();
                    unsafe {
                        libc::munmap(ptr as *mut libc::c_void, len);
                    }
                } else {
                    f.failed = true;
                }
                f.cleanup();
                f.ready = true;
            }
            zwlr_screencopy_frame_v1::Event::Failed => {
                let f = state.current_mut();
                f.failed = true;
                f.cleanup();
            }
            _ => {}
        }
    }
}

struct CaptureSession {
    conn: Connection,
    queue: EventQueue<WlState>,
    state: WlState,
    output_index: usize,
}

fn find_session(output_name: &str) -> Result<CaptureSession> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<WlState>(&conn)?;
    let qh = queue.handle();

    // We need a temporary state to bind globals. Bind shm and screencopy first.
    let shm: WlShm = globals.bind(&qh, 1..=1, ())?;
    let screencopy: ZwlrScreencopyManagerV1 = globals.bind(&qh, 1..=3, ())?;
    let xdg_mgr: ZxdgOutputManagerV1 = globals.bind(&qh, 1..=3, ())?;

    // Discover wl_output globals.
    let mut outputs: Vec<OutputInfo> = Vec::new();
    for global in globals.contents().clone_list() {
        if global.interface == "wl_output" {
            let output: WlOutput = globals.bind(&qh, 1..=global.version.min(4), ())?;
            outputs.push(OutputInfo { output: Some(output), ..Default::default() });
        }
    }

    let mut state = WlState {
        shm,
        outputs,
        screencopy,
        current: None,
        deadline_ready: false,
    };

    // Attach xdg-output listeners to get stable output names.
    let output_proxies: Vec<WlOutput> = state
        .outputs
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let out = o.output.as_ref().unwrap();
            let _xdg: ZxdgOutputV1 = xdg_mgr.get_xdg_output(out, &qh, i);
            out.clone()
        })
        .collect();
    let _ = output_proxies;

    queue.roundtrip(&mut state)?;
    queue.roundtrip(&mut state)?;

    let idx = state
        .outputs
        .iter()
        .position(|o| o.name.as_deref() == Some(output_name))
        .ok_or_else(|| anyhow!("output '{output_name}' not found"))?;

    Ok(CaptureSession { conn, queue, state, output_index: idx })
}

/// Capture frames from `output_name` until `should_stop` or `on_frame` returns false.
/// The callback receives raw BGRA pixels, width and height.
pub fn capture_frames<F>(output_name: &str, should_stop: &dyn Fn() -> bool, mut on_frame: F) -> Result<()>
where
    F: FnMut(&[u8], u32, u32) -> bool,
{
    // Wait briefly for the virtual output to appear (mmsg returns before the output is mapped).
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut session = loop {
        match find_session(output_name) {
            Ok(s) => break s,
            Err(e) => {
                if Instant::now() > deadline {
                    return Err(e);
                }
                if should_stop() {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    };

    let qh = session.queue.handle();
    let mut frame_seq: u64 = 0;
    loop {
        if should_stop() {
            break;
        }
        let output = session.state.outputs[session.output_index]
            .output
            .clone()
            .ok_or_else(|| anyhow!("missing output proxy"))?;
        let frame = session
            .state
            .screencopy
            .capture_output(1, &output, &qh, ());
        session.state.current = Some(FrameState {
            frame,
            format: 0,
            width: 0,
            height: 0,
            stride: 0,
            buffer: None,
            pool: None,
            file: None,
            mapping: None,
            ready: false,
            failed: false,
            data: Vec::new(),
        });

        // Wait for this frame to complete.
        let ready = loop {
            session.queue.blocking_dispatch(&mut session.state)?;
            let f = session.state.current.as_ref().unwrap();
            if f.failed {
                break false;
            }
            if f.ready {
                break true;
            }
        };

        let mut current = session.state.current.take().unwrap();
        if !ready {
            let _ = session.conn.flush();
            continue;
        }
        let w = current.width;
        let h = current.height;
        let data = std::mem::take(&mut current.data);
        drop(current);

        frame_seq += 1;
        if !on_frame(&data, w, h) {
            break;
        }
        let _ = frame_seq;
    }
    Ok(())
}
