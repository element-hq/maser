//! The microphone and the speaker (cpal), as voice messages, video playback and calls use them.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SizedSample, Stream};

/// Linear resampler: `step` input samples per output sample.
pub(crate) struct Resampler {
    step: f32,
    pos: f32,
    last: i16,
}

impl Resampler {
    pub(crate) fn new(from_hz: u32, to_hz: u32) -> Self {
        Self {
            step: from_hz as f32 / to_hz as f32,
            pos: 1.0,
            last: 0,
        }
    }

    pub(crate) fn run(&mut self, inp: &[i16]) -> Vec<i16> {
        if inp.is_empty() {
            return Vec::new();
        }
        if self.step == 1.0 {
            return inp.to_vec();
        }
        let n = inp.len();
        let at = |k: usize| if k == 0 { self.last } else { inp[k - 1] };
        let mut out = Vec::with_capacity((n as f32 / self.step) as usize + 2);
        let mut p = self.pos; // fractional index into [last, inp[0], inp[1], ..]
        while p + 1.0 <= n as f32 {
            let k = p as usize;
            let f = p - k as f32;
            out.push((at(k) as f32 * (1.0 - f) + at(k + 1) as f32 * f) as i16);
            p += self.step;
        }
        self.last = inp[n - 1];
        self.pos = p - n as f32;
        out
    }
}

/// The microphone of that name (else the default), started: `sink` gets what it hears as
/// 48 kHz mono.
pub(crate) fn microphone(
    mic: Option<&str>,
    mut sink: impl FnMut(Vec<i16>) + Send + 'static,
) -> Result<Stream, String> {
    let host = cpal::default_host();
    let input = mic
        .and_then(|n| {
            host.input_devices()
                .ok()?
                .find(|d| d.name().ok().as_deref() == Some(n))
        })
        .or_else(|| host.default_input_device())
        .ok_or("no microphone")?;
    let icfg = input.default_input_config().map_err(|e| e.to_string())?;
    let (ich, irate) = (icfg.channels() as usize, icfg.sample_rate().0);
    let mut rs = Resampler::new(irate, 48_000);
    let sink = move |mono: Vec<i16>| sink(rs.run(&mono));
    let i = match icfg.sample_format() {
        cpal::SampleFormat::F32 => capture::<f32>(&input, &icfg.into(), ich, sink),
        cpal::SampleFormat::I16 => capture::<i16>(&input, &icfg.into(), ich, sink),
        cpal::SampleFormat::U16 => capture::<u16>(&input, &icfg.into(), ich, sink),
        f => return Err(format!("unsupported microphone sample format {f:?}")),
    }?;
    i.play().map_err(|e| e.to_string())?;
    Ok(i)
}

/// A started stream on that speaker, which `source` fills (floats, whatever the device takes).
pub(crate) fn speaker(
    output: &cpal::Device,
    cfg: cpal::SupportedStreamConfig,
    source: impl FnMut(&mut [f32]) + Send + 'static,
) -> Result<Stream, String> {
    let o = match cfg.sample_format() {
        cpal::SampleFormat::F32 => playback::<f32>(output, &cfg.into(), source),
        cpal::SampleFormat::I16 => playback::<i16>(output, &cfg.into(), source),
        cpal::SampleFormat::U16 => playback::<u16>(output, &cfg.into(), source),
        f => return Err(format!("unsupported speaker sample format {f:?}")),
    }?;
    o.play().map_err(|e| e.to_string())?;
    Ok(o)
}

fn capture<T: SizedSample>(
    dev: &cpal::Device,
    cfg: &cpal::StreamConfig,
    ch: usize,
    mut sink: impl FnMut(Vec<i16>) + Send + 'static,
) -> Result<Stream, String>
where
    i16: FromSample<T>,
{
    dev.build_input_stream(
        cfg,
        move |data: &[T], _| {
            sink(
                data.chunks(ch)
                    .map(|f| {
                        (f.iter().map(|&s| i16::from_sample(s) as i32).sum::<i32>() / ch as i32)
                            as i16
                    })
                    .collect(),
            )
        },
        |e| eprintln!("microphone: {e}"),
        None,
    )
    .map_err(|e| e.to_string())
}

fn playback<T: SizedSample + FromSample<f32>>(
    dev: &cpal::Device,
    cfg: &cpal::StreamConfig,
    mut source: impl FnMut(&mut [f32]) + Send + 'static,
) -> Result<Stream, String> {
    let mut scratch: Vec<f32> = Vec::new();
    dev.build_output_stream(
        cfg,
        move |data: &mut [T], _| {
            scratch.resize(data.len(), 0.0);
            source(&mut scratch);
            for (d, s) in data.iter_mut().zip(&scratch) {
                *d = T::from_sample(*s);
            }
        },
        |e| eprintln!("speaker: {e}"),
        None,
    )
    .map_err(|e| e.to_string())
}
