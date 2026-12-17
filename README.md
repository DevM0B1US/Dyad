# Dyad

Second monitor on an Android phone using a USB-C cable. No Wi-Fi, no pairing, no browser UI.

## Crates

- `crates/core`: wire protocol and H.264 access unit splitter
- `crates/ui`: egui interface used by both apps
- `crates/host`: desktop app (`dyad`) for Linux Wayland and MangoWM
- `crates/android`: Android app built from the same workspace

## Host requirements

- MangoWM with `mmsg` (`create_virtual_output`)
- `adb` from android-tools
- `ffmpeg` with VAAPI (`h264_vaapi`) or libx264 fallback
- Wayland session with `wlr-screencopy`

## Run host

```sh
cargo run --release -p dyad-host
```

## Build host

```sh
cargo build --release -p dyad-host
```

Binary is at `target/release/dyad`.

## Phone setup

Enable USB debugging once on the phone, plug in the USB-C cable, then open the Dyad app.
The host runs `adb reverse tcp:27183 tcp:27183`, creates the `Phone` virtual monitor when
the phone connects, and removes it when the stream ends.
