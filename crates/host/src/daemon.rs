//! Host daemon: adb port forwarding, TCP server, virtual monitor lifecycle, H.264 pipeline.

use std::fs::File;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use dyad_core::{
    is_keyframe, AuSplitter, FrameHeader, Handshake, CODEC_H264, DEFAULT_OUTPUT_NAME,
    DEFAULT_PORT, FLAG_KEYFRAME,
};
use dyad_ui::{Status, UiState};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const FPS: u32 = 60;

pub fn start(ui: Arc<Mutex<UiState>>, stop: Arc<AtomicBool>) {
    start_adb_forwarder();
    thread::spawn(move || {
        let listener = match TcpListener::bind(("127.0.0.1", DEFAULT_PORT)) {
            Ok(l) => l,
            Err(e) => {
                set_ui(&ui, |s| {
                    s.status = Status::Error;
                    s.title = "Port 27183 busy".into();
                    s.detail = format!("Could not listen on localhost: {e}");
                });
                return;
            }
        };
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stop.store(false, Ordering::Relaxed);
                    if let Err(e) = handle_client(stream, &ui, &stop) {
                        set_ui(&ui, |s| {
                            s.status = Status::Error;
                            s.title = "Stream error".into();
                            s.detail = format!("{e:#}");
                            s.fps = 0.0;
                        });
                        thread::sleep(Duration::from_millis(800));
                    }
                    stop.store(false, Ordering::Relaxed);
                    destroy_virtual_output();
                    reset_waiting(&ui);
                }
                Err(_) => thread::sleep(Duration::from_millis(200)),
            }
        }
    });
}

fn start_adb_forwarder() {
    thread::spawn(|| loop {
        // `adb reverse` routes 127.0.0.1:27183 on the phone over USB to our listener.
        let ok = Command::new("adb")
            .args(["reverse", "tcp:27183", "tcp:27183"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            thread::sleep(Duration::from_secs(1));
            continue;
        }
        // Keep the reverse tunnel alive while the device stays connected.
        loop {
            thread::sleep(Duration::from_secs(2));
            let state = Command::new("adb")
                .arg("get-state")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if !matches!(state, Ok(s) if s.success()) {
                let _ = Command::new("adb")
                    .args(["reverse", "--remove", "tcp:27183"])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                break;
            }
            let _ = Command::new("adb")
                .args(["reverse", "tcp:27183", "tcp:27183"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    });
}

fn set_ui<F: FnOnce(&mut UiState)>(ui: &Arc<Mutex<UiState>>, f: F) {
    if let Ok(mut s) = ui.lock() {
        f(&mut s);
    }
}

fn reset_waiting(ui: &Arc<Mutex<UiState>>) {
    set_ui(ui, |s| {
        s.status = Status::WaitingForPhone;
        s.title = "Waiting for phone".into();
        s.detail = "Plug in USB-C and open Dyad on your phone.".into();
        s.fps = 0.0;
        s.mbps = 0.0;
        s.frames = 0;
    });
}

fn virtual_output_exists() -> bool {
    Command::new("mmsg")
        .args(["get", "all-monitors"])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout).contains(&format!("\"name\":\"{DEFAULT_OUTPUT_NAME}\""))
        })
        .unwrap_or(false)
}

fn ensure_virtual_output() -> Result<()> {
    if virtual_output_exists() {
        return Ok(());
    }
    let out = Command::new("mmsg")
        .arg("dispatch")
        .arg(format!("create_virtual_output,{DEFAULT_OUTPUT_NAME}"))
        .output()
        .context("failed to run mmsg (is MangoWM running?)")?;
    if !out.status.success() {
        return Err(anyhow!("mmsg failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    thread::sleep(Duration::from_millis(500));
    Ok(())
}

fn destroy_virtual_output() {
    let _ = Command::new("mmsg")
        .args(["dispatch", "destroy_all_virtual_output"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

struct Encoder {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    name: &'static str,
}

fn spawn_encoder() -> Result<Encoder> {
    let log = File::create("/tmp/dyad-ffmpeg.log").ok();
    let base = ["-hide_banner", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "bgra"]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
    let input = [
        "-s", "1920x1080", "-r", "60", "-i", "pipe:0",
    ]
    .into_iter()
    .map(String::from)
    .collect::<Vec<_>>();

    let vaapi = Path::new("/dev/dri/renderD128").exists();
    let mut args: Vec<String> = Vec::new();
    args.extend(base.iter().cloned());
    args.extend(input.iter().cloned());
    let name;
    if vaapi {
        name = "vaapi";
        args.extend(
            [
                "-vaapi_device", "/dev/dri/renderD128",
                "-vf", "scale=out_color_matrix=bt709:out_range=tv,format=nv12,hwupload",
                "-c:v", "h264_vaapi",
                "-profile:v", "high",
                "-bf", "0",
                "-g", "60",
                "-qp", "20",
                "-async_depth", "1",
                "-colorspace", "bt709",
                "-color_primaries", "bt709",
                "-color_trc", "bt709",
                "-color_range", "tv",
                "-bsf:v", "h264_metadata=aud=insert",
            ]
            .into_iter()
            .map(String::from),
        );
    } else {
        name = "x264";
        args.extend(
            [
                "-vf", "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p",
                "-c:v", "libx264",
                "-preset", "ultrafast",
                "-tune", "zerolatency",
                "-profile:v", "high",
                "-bf", "0",
                "-g", "60",
                "-crf", "18",
                "-colorspace", "bt709",
                "-color_primaries", "bt709",
                "-color_trc", "bt709",
                "-color_range", "tv",
                "-x264-params", "aud=1:repeat-headers=1",
            ]
            .into_iter()
            .map(String::from),
        );
    }
    args.extend(["-f", "h264", "pipe:1"].into_iter().map(String::from));

    let stderr = match log {
        Some(f) => Stdio::from(f),
        None => Stdio::null(),
    };
    let mut child = Command::new("ffmpeg")
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr)
        .spawn()
        .context("failed to spawn ffmpeg")?;
    let stdin = child.stdin.take().ok_or_else(|| anyhow!("ffmpeg stdin unavailable"))?;
    let stdout = child.stdout.take().ok_or_else(|| anyhow!("ffmpeg stdout unavailable"))?;
    Ok(Encoder { child, stdin, stdout, name })
}

fn write_packet(stream: &mut TcpStream, header: &FrameHeader, payload: &[u8]) -> std::io::Result<()> {
    stream.write_all(&header.encode())?;
    stream.write_all(payload)
}

fn handle_client(mut stream: TcpStream, ui: &Arc<Mutex<UiState>>, stop: &Arc<AtomicBool>) -> Result<()> {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

    set_ui(ui, |s| {
        s.status = Status::Connecting;
        s.title = "Phone connected".into();
        s.detail = "Starting virtual monitor".into();
        s.fps = 0.0;
        s.mbps = 0.0;
        s.frames = 0;
    });

    ensure_virtual_output()?;

    let handshake = Handshake { width: WIDTH, height: HEIGHT, fps: FPS, codec: CODEC_H264 };
    stream.write_all(&handshake.encode()).context("send handshake")?;

    let mut encoder = spawn_encoder()?;
    let encoder_name = encoder.name;
    let stdin = encoder.stdin;
    let mut stdout = encoder.stdout;

    let stop_capture = stop.clone();
    let capture_handle = thread::spawn(move || {
        let mut stdin = stdin;
        let result = crate::capture::capture_frames(
            DEFAULT_OUTPUT_NAME,
            &|| stop_capture.load(Ordering::Relaxed),
            |data, w, h| {
                if w != WIDTH || h != HEIGHT {
                    return false;
                }
                stdin.write_all(data).is_ok()
            },
        );
        if result.is_err() {
            stop_capture.store(true, Ordering::Relaxed);
        }
    });

    set_ui(ui, |s| {
        s.status = Status::Streaming;
        s.title = "Streaming to phone".into();
        s.detail = format!("{}, USB via adb", DEFAULT_OUTPUT_NAME);
        s.resolution = format!("{WIDTH}x{HEIGHT} @ {FPS}");
        s.encoder = encoder_name.to_string();
    });

    let mut splitter = AuSplitter::new();
    let mut buf = [0u8; 64 * 1024];
    let frame_us = 1_000_000u64 / FPS as u64;
    let mut pts_us: u64 = 0;
    let mut frames: u64 = 0;
    let mut window_frames: u64 = 0;
    let mut bytes_window: u64 = 0;
    let mut last_stat = Instant::now();
    let mut stream_err: Option<anyhow::Error> = None;

    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let n = match stdout.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                stream_err = Some(anyhow!("ffmpeg read failed: {e}"));
                break;
            }
        };
        let aus = splitter.push(&buf[..n]);
        for au in aus {
            let flags = if is_keyframe(&au) { FLAG_KEYFRAME } else { 0 };
            let header = FrameHeader { len: au.len() as u32, flags, pts_us };
            if let Err(e) = write_packet(&mut stream, &header, &au) {
                stream_err = Some(anyhow!("client write failed: {e}"));
                stop.store(true, Ordering::Relaxed);
                break;
            }
            pts_us += frame_us;
            frames += 1;
            window_frames += 1;
            bytes_window += header.len as u64 + FrameHeader::SIZE as u64;

            if last_stat.elapsed() >= Duration::from_millis(300) {
                let secs = last_stat.elapsed().as_secs_f32();
                let mbps = (bytes_window as f32 * 8.0 / 1_000_000.0) / secs.max(0.001);
                let fps = window_frames as f32 / secs.max(0.001);
                set_ui(ui, |s| {
                    s.fps = fps;
                    s.mbps = mbps;
                    s.frames = frames;
                });
                window_frames = 0;
                bytes_window = 0;
                last_stat = Instant::now();
            }
        }
        if stream_err.is_some() {
            break;
        }
    }

    stop.store(true, Ordering::Relaxed);
    let _ = encoder.child.kill();
    let _ = encoder.child.wait();
    let _ = capture_handle.join();

    if let Some(e) = stream_err {
        // Client disconnects are normal; only report unexpected pipeline errors.
        if !e.to_string().contains("Broken pipe")
            && !e.to_string().contains("Connection reset")
            && !e.to_string().contains("timed out")
        {
            return Err(e);
        }
    }
    Ok(())
}
