use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;
use rubato::{FftFixedIn, Resampler};
use rtrb::{Consumer, Producer, RingBuffer};
use tracing::{info, warn};

use crate::config::AudioConfig;
use crate::error::EngineError;

pub struct AudioCapture {
    _stream: cpal::Stream,
    recording: Arc<AtomicBool>,
    consumer: Consumer<f32>,
    device_sample_rate: u32,
    channels: usize,
    min_clip_ms: u64,
    max_clip_ms: u64,
    target_sample_rate: u32,
}

impl AudioCapture {
    pub fn open_default(cfg: &AudioConfig) -> Result<Self, EngineError> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| EngineError::Input("no default audio input device found".into()))?;

        let supported = device
            .default_input_config()
            .map_err(|e| EngineError::Input(format!("default_input_config failed: {e}")))?;

        let device_sample_rate = supported.sample_rate().0;
        let channels = supported.channels() as usize;
        let sample_format = supported.sample_format();

        // Pre-allocate lock-free ring buffer for max_clip_ms + 2s headroom.
        let capacity_secs = (cfg.max_clip_ms / 1000).max(1) as usize + 2;
        let ring_capacity = (device_sample_rate as usize) * channels * capacity_secs;
        let (mut producer, consumer) = RingBuffer::<f32>::new(ring_capacity);

        let recording = Arc::new(AtomicBool::new(false));
        let recording_cb = Arc::clone(&recording);

        let stream_config: cpal::StreamConfig = supported.into();

        let stream = match sample_format {
            SampleFormat::F32 => device.build_input_stream(
                &stream_config,
                move |data: &[f32], _| {
                    if !recording_cb.load(Ordering::Relaxed) {
                        return;
                    }
                    push_samples_rt(&mut producer, data);
                },
                |err| warn!(error = %err, "cpal input stream error"),
                None,
            ),
            SampleFormat::I16 => device.build_input_stream(
                &stream_config,
                move |data: &[i16], _| {
                    if !recording_cb.load(Ordering::Relaxed) {
                        return;
                    }
                    push_i16_rt(&mut producer, data);
                },
                |err| warn!(error = %err, "cpal input stream error"),
                None,
            ),
            SampleFormat::U16 => device.build_input_stream(
                &stream_config,
                move |data: &[u16], _| {
                    if !recording_cb.load(Ordering::Relaxed) {
                        return;
                    }
                    push_u16_rt(&mut producer, data);
                },
                |err| warn!(error = %err, "cpal input stream error"),
                None,
            ),
            other => {
                return Err(EngineError::Input(format!(
                    "unsupported input sample format: {other:?}"
                )))
            }
        }
        .map_err(|e| EngineError::Input(format!("failed to build input stream: {e}")))?;

        stream
            .play()
            .map_err(|e| EngineError::Input(format!("failed to start audio stream: {e}")))?;

        info!(
            device_sample_rate,
            channels,
            target_sample_rate = cfg.target_sample_rate,
            "audio input stream opened"
        );

        Ok(Self {
            _stream: stream,
            recording,
            consumer,
            device_sample_rate,
            channels,
            min_clip_ms: cfg.min_clip_ms,
            max_clip_ms: cfg.max_clip_ms,
            target_sample_rate: cfg.target_sample_rate,
        })
    }

    pub fn start_recording(&mut self) {
        // Drain any stale samples before starting a new utterance.
        while self.consumer.pop().is_ok() {}
        self.recording.store(true, Ordering::Release);
    }

    pub fn stop_and_take_16khz_mono(&mut self) -> Result<Option<Vec<f32>>, EngineError> {
        self.recording.store(false, Ordering::Release);

        let available = self.consumer.slots();
        if available == 0 {
            return Ok(None);
        }

        let mut raw = Vec::with_capacity(available);
        while let Ok(sample) = self.consumer.pop() {
            raw.push(sample);
        }

        let mono = downmix_to_mono(&raw, self.channels);
        let duration_ms = (mono.len() as u64 * 1000) / (self.device_sample_rate as u64).max(1);
        if duration_ms < self.min_clip_ms {
            return Ok(None);
        }

        let max_samples =
            ((self.max_clip_ms as usize) * (self.device_sample_rate as usize)) / 1000;
        let clipped = if mono.len() > max_samples {
            &mono[..max_samples]
        } else {
            &mono[..]
        };

        let resampled = resample_to_target(
            clipped,
            self.device_sample_rate,
            self.target_sample_rate,
        )?;
        Ok(Some(resampled))
    }

    pub fn cancel_recording(&mut self) {
        self.recording.store(false, Ordering::Release);
        while self.consumer.pop().is_ok() {}
    }
}

/// Real-time safe push: zero heap allocations, zero mutexes, zero resampling.
#[inline]
fn push_samples_rt(producer: &mut Producer<f32>, data: &[f32]) {
    for &s in data {
        if producer.push(s).is_err() {
            break;
        }
    }
}

#[inline]
fn push_i16_rt(producer: &mut Producer<f32>, data: &[i16]) {
    for &s in data {
        let f = s as f32 / i16::MAX as f32;
        if producer.push(f).is_err() {
            break;
        }
    }
}

#[inline]
fn push_u16_rt(producer: &mut Producer<f32>, data: &[u16]) {
    for &s in data {
        let f = (s as f32 - 32768.0) / 32768.0;
        if producer.push(f).is_err() {
            break;
        }
    }
}

pub fn downmix_to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    let frames = interleaved.len() / channels;
    let mut mono = Vec::with_capacity(frames);
    let inv = 1.0 / (channels as f32);
    for frame in interleaved.chunks_exact(channels) {
        let sum: f32 = frame.iter().copied().sum();
        mono.push(sum * inv);
    }
    mono
}

pub fn resample_to_target(
    mono: &[f32],
    from_rate: u32,
    to_rate: u32,
) -> Result<Vec<f32>, EngineError> {
    if from_rate == to_rate || mono.is_empty() {
        return Ok(mono.to_vec());
    }

    let chunk_size = 1024usize;
    let mut resampler = FftFixedIn::<f32>::new(
        from_rate as usize,
        to_rate as usize,
        chunk_size,
        2,
        1,
    )
    .map_err(|e| EngineError::Input(format!("rubato init failed: {e}")))?;

    let expected_len = (mono.len() as f64 * to_rate as f64 / from_rate as f64).ceil() as usize;
    let mut out = Vec::with_capacity(expected_len + chunk_size);

    let mut idx = 0;
    while idx < mono.len() {
        let end = (idx + chunk_size).min(mono.len());
        let mut chunk = mono[idx..end].to_vec();
        if chunk.len() < chunk_size {
            chunk.resize(chunk_size, 0.0);
        }
        let res = resampler
            .process(&[chunk], None)
            .map_err(|e| EngineError::Input(format!("rubato process failed: {e}")))?;
        if let Some(ch0) = res.into_iter().next() {
            out.extend_from_slice(&ch0);
        }
        idx += chunk_size;
    }

    out.truncate(expected_len);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmixes_stereo_to_mono() {
        let stereo = vec![1.0, 0.0, 0.5, 0.5, -1.0, 1.0];
        let mono = downmix_to_mono(&stereo, 2);
        assert_eq!(mono, vec![0.5, 0.5, 0.0]);
    }

    #[test]
    fn resamples_48k_to_16k() {
        let input = vec![0.25f32; 4800]; // 100 ms at 48 kHz
        let out = resample_to_target(&input, 48_000, 16_000).unwrap();
        assert_eq!(out.len(), 1600);
    }
}
