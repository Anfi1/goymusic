use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use std::f64::consts::TAU;

pub(super) const FFT_SIZE: usize = 8192;
const BIN_COUNT: usize = FFT_SIZE / 2;
const CAPTURE_CAPACITY: usize = FFT_SIZE * 2;
const SMOOTHING: f32 = 0.65;

#[derive(Clone, Copy, Default)]
struct Complex {
    re: f32,
    im: f32,
}

struct Workspace {
    history: Vec<f32>,
    write: usize,
    window: Vec<f32>,
    twiddles: Vec<Complex>,
    frequency: Vec<Complex>,
    smoothed: Vec<f32>,
    bins: Vec<f32>,
}

impl Workspace {
    fn new() -> Self {
        let window = (0..FFT_SIZE).map(|i| {
            let phase = TAU * i as f64 / FFT_SIZE as f64;
            (0.42 - 0.5 * phase.cos() + 0.08 * (2.0 * phase).cos()) as f32
        }).collect();
        let twiddles = (0..BIN_COUNT).map(|i| {
            let phase = -TAU * i as f64 / FFT_SIZE as f64;
            Complex { re: phase.cos() as f32, im: phase.sin() as f32 }
        }).collect();
        Self {
            history: vec![0.0; FFT_SIZE], write: 0, window, twiddles,
            frequency: vec![Complex::default(); FFT_SIZE],
            smoothed: vec![0.0; BIN_COUNT], bins: vec![f32::NEG_INFINITY; BIN_COUNT],
        }
    }

    fn reset(&mut self) {
        self.history.fill(0.0);
        self.smoothed.fill(0.0);
        self.write = 0;
    }

    fn analyze(&mut self) -> &[f32] {
        for i in 0..FFT_SIZE {
            self.frequency[i] = Complex {
                re: self.history[(self.write + i) % FFT_SIZE] * self.window[i], im: 0.0,
            };
        }

        // Iterative in-place radix-2 FFT; all tables and storage are reused.
        let mut reversed = 0;
        for i in 1..FFT_SIZE {
            let mut bit = FFT_SIZE >> 1;
            while reversed & bit != 0 {
                reversed ^= bit;
                bit >>= 1;
            }
            reversed ^= bit;
            if i < reversed { self.frequency.swap(i, reversed); }
        }
        let mut len = 2;
        while len <= FFT_SIZE {
            let half = len / 2;
            let stride = FFT_SIZE / len;
            for start in (0..FFT_SIZE).step_by(len) {
                for i in 0..half {
                    let even = start + i;
                    let odd = even + half;
                    let w = self.twiddles[i * stride];
                    let value = self.frequency[odd];
                    let product = Complex {
                        re: value.re * w.re - value.im * w.im,
                        im: value.re * w.im + value.im * w.re,
                    };
                    let previous = self.frequency[even];
                    self.frequency[even] = Complex {
                        re: previous.re + product.re, im: previous.im + product.im,
                    };
                    self.frequency[odd] = Complex {
                        re: previous.re - product.re, im: previous.im - product.im,
                    };
                }
            }
            len *= 2;
        }

        for i in 0..BIN_COUNT {
            let value = self.frequency[i];
            let magnitude = (value.re * value.re + value.im * value.im).sqrt() / FFT_SIZE as f32;
            self.smoothed[i] = SMOOTHING * self.smoothed[i] + (1.0 - SMOOTHING) * magnitude;
            self.bins[i] = 20.0 * self.smoothed[i].log10();
        }
        &self.bins
    }
}

struct Capture {
    consumer: HeapCons<f32>,
    producer: Option<HeapProd<f32>>,
}

pub(super) struct Spectrum {
    capture: Option<Capture>,
    workspace: Option<Workspace>,
    enabled: bool,
}

impl Spectrum {
    pub(super) const fn new() -> Self {
        Self { capture: None, workspace: None, enabled: false }
    }

    pub(super) fn enabled(&self) -> bool { self.enabled }

    // Called only by the transport thread, never by the real-time callback.
    pub(super) fn activate(&mut self) -> HeapProd<f32> {
        debug_assert!(!self.enabled);
        if self.capture.is_none() {
            let (producer, consumer) = HeapRb::new(CAPTURE_CAPACITY).split();
            self.capture = Some(Capture { consumer, producer: Some(producer) });
            self.workspace = Some(Workspace::new());
        }
        self.reset();
        self.enabled = true;
        self.capture.as_mut().unwrap().producer.take().unwrap()
    }

    pub(super) fn deactivate(&mut self, producer: HeapProd<f32>) {
        debug_assert!(self.enabled);
        self.enabled = false;
        self.reset();
        self.capture.as_mut().unwrap().producer = Some(producer);
    }

    pub(super) fn reset(&mut self) {
        if let Some(capture) = &mut self.capture {
            while capture.consumer.try_pop().is_some() {}
        }
        if let Some(workspace) = &mut self.workspace { workspace.reset(); }
    }

    // None gates disabled and idle consumers: no fresh PCM means no FFT work.
    pub(super) fn read(&mut self) -> Option<&[f32]> {
        if !self.enabled { return None }
        let capture = self.capture.as_mut().unwrap();
        let available = capture.consumer.occupied_len();
        if available == 0 { return None }
        if available > FFT_SIZE { capture.consumer.skip(available - FFT_SIZE); }
        let count = available.min(FFT_SIZE);
        let workspace = self.workspace.as_mut().unwrap();
        for _ in 0..count {
            workspace.history[workspace.write] = capture.consumer.try_pop().unwrap();
            workspace.write = (workspace.write + 1) % FFT_SIZE;
        }
        Some(workspace.analyze())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_peak_smoothing_and_idle_gating() {
        let mut spectrum = Spectrum::new();
        assert!(spectrum.read().is_none());
        let mut producer = spectrum.activate();
        assert!(spectrum.read().is_none());

        let peak = 137;
        for n in 0..FFT_SIZE {
            let phase = TAU * (peak * n) as f64 / FFT_SIZE as f64;
            assert!(producer.try_push(phase.sin() as f32).is_ok());
        }
        let first = spectrum.read().unwrap();
        let actual = (0..BIN_COUNT).max_by(|&a, &b| first[a].total_cmp(&first[b])).unwrap();
        assert_eq!(actual, peak);
        // Unit sine * Blackman coherent gain (0.42) * initial smoothing (0.35).
        assert!((first[peak] - 20.0 * 0.0735f32.log10()).abs() < 0.01);
        assert!(spectrum.read().is_none(), "idle input must not rerun the FFT");

        for n in FFT_SIZE..FFT_SIZE * 2 {
            let phase = TAU * (peak * n) as f64 / FFT_SIZE as f64;
            assert!(producer.try_push(phase.sin() as f32).is_ok());
        }
        assert!(spectrum.read().unwrap()[peak] > 20.0 * 0.12f32.log10());

        spectrum.deactivate(producer);
        assert!(spectrum.read().is_none());
        let _producer = spectrum.activate();
        assert!(spectrum.read().is_none());
    }
}
