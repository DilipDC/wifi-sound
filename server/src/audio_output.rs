use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SampleRate, SizedSample};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, SyncSender},
        Arc,
    },
    thread,
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct PlaybackDevice {
    pub name: String,
    pub is_default: bool,
}

pub fn list_playback_devices() -> Result<Vec<PlaybackDevice>, String> {
    let host = cpal::default_host();
    let default_name = host.default_output_device().and_then(|device| device.name().ok());
    let devices = host.output_devices()
        .map_err(|error| format!("Could not list Windows playback devices: {error}"))?;
    let mut result = Vec::new();
    for device in devices {
        let Ok(name) = device.name() else { continue };
        if result.iter().any(|item: &PlaybackDevice| item.name == name) {
            continue;
        }
        result.push(PlaybackDevice {
            is_default: default_name.as_deref() == Some(name.as_str()),
            name,
        });
    }
    result.sort_by_key(|device| !device.is_default);
    Ok(result)
}

pub fn run_phone_mic_output(
    device_name: String,
    receiver: Receiver<Vec<f32>>,
    stop: Arc<AtomicBool>,
    error_tx: Sender<String>,
    ready_tx: SyncSender<Result<(), String>>,
) {
    let result = (|| -> Result<cpal::Stream, String> {
        let host = cpal::default_host();
        let devices = host.output_devices()
            .map_err(|error| format!("Could not enumerate playback devices: {error}"))?;
        let device = devices.into_iter()
            .find(|device| device.name().ok().as_deref() == Some(device_name.as_str()))
            .ok_or_else(|| format!("Playback device not found: {device_name}"))?;

        // The browser sends 48 kHz mono float PCM. Choose a matching 48 kHz
        // stereo float output format so the virtual cable receives native PCM.
        let supported = device.supported_output_configs()
            .map_err(|error| format!("Could not inspect {device_name}: {error}"))?
            .find(|config| {
                config.channels() >= 2
                    && config.sample_format() == SampleFormat::F32
                    && config.min_sample_rate().0 <= 48_000
                    && config.max_sample_rate().0 >= 48_000
            })
            .ok_or_else(|| format!(
                "{device_name} has no 48 kHz stereo float output format. Set the device to 48 kHz in Windows Sound settings."
            ))?;
        let supported = supported.with_sample_rate(SampleRate(48_000));
        let config: cpal::StreamConfig = supported.into();
        let channels = config.channels as usize;
        let mut pending = VecDeque::<f32>::with_capacity(48_000);
        let stream_error_tx = error_tx.clone();

        let stream = device.build_output_stream(
            &config,
            move |output: &mut [f32], _| {
                let frames_needed = output.len() / channels.max(1);
                while pending.len() < frames_needed {
                    match receiver.try_recv() {
                        Ok(samples) => pending.extend(samples),
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                    }
                }
                for frame in output.chunks_mut(channels.max(1)) {
                    let sample = pending.pop_front().unwrap_or(0.0).clamp(-1.0, 1.0);
                    for channel in frame {
                        *channel = sample;
                    }
                }
            },
            move |error| {
                let _ = stream_error_tx.send(format!("Phone microphone output error: {error}"));
            },
            None,
        ).map_err(|error| format!("Could not open {device_name}: {error}"))?;

        stream.play()
            .map_err(|error| format!("Could not start {device_name}: {error}"))?;
        Ok(stream)
    })();

    match result {
        Ok(stream) => {
            let _ = ready_tx.send(Ok(()));
            while !stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(40));
            }
            drop(stream);
        }
        Err(error) => {
            let _ = ready_tx.send(Err(error.clone()));
            let _ = error_tx.send(format!("Phone microphone unavailable: {error}"));
        }
    }
}
