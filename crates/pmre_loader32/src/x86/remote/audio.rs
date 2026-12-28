//! Stereo 48 kHz signed PCM. Capture only this process tree. There is
//! deliberately no fallback to recording the default output device.
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use wasapi::*;

const FRAME: usize = 4;
const LIMIT: usize = 4800 * FRAME;

#[derive(Default)]
pub(super) struct Audio {
    queue: Mutex<VecDeque<u8>>,
    pub failed: AtomicBool,
    pub muted: AtomicBool,
}

impl Audio {
    pub fn push(&self, data: &[u8]) {
        let mut queue = self.queue.lock().unwrap();
        queue.extend(data);
        let excess = queue.len().saturating_sub(LIMIT);
        queue.drain(..excess);
    }

    pub fn append_to(&self, out: &mut Vec<u8>) {
        out.extend(self.queue.lock().unwrap().drain(..));
    }

    pub fn run(&self, host: bool, stop: &AtomicBool) {
        if let Err(e) = self.stream(host, stop) {
            super::super::log::log!("remote audio: {e}");
            self.failed.store(true, Ordering::Relaxed);
        }
    }

    fn stream(&self, host: bool, stop: &AtomicBool) -> Result<(), Box<dyn std::error::Error>> {
        initialize_mta().ok()?;
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                // SAFETY: paired with initialize_mta on this audio thread.
                unsafe { deinitialize() };
            }
        }
        let _apartment = Apartment;
        let format = WaveFormat::new(16, 16, SampleType::Int, 48000, 2, None);
        if host {
            let mut client =
                AudioClient::new_application_loopback_client(std::process::id(), true)?;
            client.initialize_client(
                &format,
                Direction::Capture,
                StreamMode::EventsShared {
                    autoconvert: true,
                    buffer_duration_hns: 0,
                },
                None,
            )?;
            let event = client.set_get_eventhandle()?;
            let capture = client.get_audiocaptureclient()?;
            let mut samples = Vec::new();
            client.start_stream()?;
            while !stop.load(Ordering::Relaxed) {
                let _ = event.wait_for_event(100);
                while let Some(frames @ 1..) = capture.get_next_packet_size()? {
                    samples.resize((frames as usize).saturating_mul(FRAME), 0);
                    let (n, _) = capture.read_from_device(&mut samples)?;
                    self.push(&samples[..(n as usize).saturating_mul(FRAME)]);
                }
            }
            client.stop_stream()?;
        } else {
            let device = DeviceEnumerator::new()?.get_default_device(Direction::Render)?;
            let mut client = device.get_iaudioclient()?;
            client.initialize_client(
                &format,
                Direction::Render,
                StreamMode::PollingShared {
                    autoconvert: true,
                    buffer_duration_hns: 500_000,
                },
                None,
            )?;
            let render = client.get_audiorenderclient()?;
            let mut data = Vec::new();
            client.start_stream()?;
            while !stop.load(Ordering::Relaxed) {
                let available =
                    (client.get_available_space_in_frames()? as usize).saturating_mul(FRAME);
                let mut queue = self.queue.lock().unwrap();
                let n = available.min(queue.len());
                data.clear();
                data.extend(queue.drain(..n));
                drop(queue);
                if n != 0 {
                    if self.muted.load(Ordering::Relaxed) {
                        data.fill(0);
                    }
                    render.write_to_device(&data, None)?;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            client.stop_stream()?;
        }
        Ok(())
    }
}
